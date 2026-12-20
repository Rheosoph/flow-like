use flow_like_types::Value;
use parking_lot::RwLock;
use serde::de::DeserializeOwned;
use std::{
    collections::HashSet,
    sync::{Arc, OnceLock, Weak},
};

use crate::flow::cell::Cell;
use crate::flow::compiled::{format::NONE_IDX, template::TemplatePin};
use crate::flow::pin::{Pin, PinType, ValueType};
use crate::flow::variable::VariableType;

use super::internal_node::InternalNode;

/// InternalPin represents a pin during execution.
///
/// Design: The execution graph is **immutable after construction**. Only the `value` changes
/// during execution. This design allows lock-free access to all graph structure and metadata.
///
/// - All metadata (id, name, type, etc.) - immutable, accessed without locks
/// - Graph connections (connected_to, depends_on) - set once during construction via OnceLock
/// - Only `value` uses RwLock as it changes during execution
pub struct InternalPin {
    // === Immutable metadata (no synchronization needed) ===
    /// Original pin ID (shared with the run template)
    pub id: Arc<str>,
    /// Pin name for lookup (shared with the run template)
    pub name: Arc<str>,
    /// Input or Output
    pub pin_type: PinType,
    /// Data type (Execution, String, Number, etc.)
    pub data_type: VariableType,
    pub value_type: ValueType,
    pub schema: Option<Arc<str>>,
    /// Whether this pin has a default value
    pub has_default: bool,
    /// Cached default value, parsed once and shared across runs
    pub default_value: Option<Arc<Value>>,
    /// Whether this is a layer relay pin
    pub layer_pin: bool,
    /// Byte buffers written here never leave memory for the run's spill directory.
    pub sensitive: bool,
    /// Pin ordering index
    pub index: u16,
    /// Parent node and the pins this one connects to and depends on.
    links: PinLinks,

    // === Mutable runtime state (needs synchronization) ===
    /// Runtime value - the ONLY field that changes during execution. Shared, so readers and
    /// override scopes hold the same value instead of deep copies.
    value: RwLock<Option<PinValue>>,
}

enum PinLinks {
    /// A pin built on its own: the `init_*` methods set each link once.
    Own(Box<OwnLinks>),
    /// Pin `pin` of a run built from a template: the run's graph holds every pin's links.
    Run { graph: Arc<RunLinks>, pin: u32 },
}

#[derive(Default)]
struct OwnLinks {
    node: OnceLock<Weak<InternalNode>>,
    connected_to: OnceLock<Vec<Weak<InternalPin>>>,
    depends_on: OnceLock<Vec<Weak<InternalPin>>>,
}

/// Where each template pin's links sit in a run's flat link array, computed once per template.
/// Pin `i` connects to the targets `offsets[2i]..offsets[2i + 1]` and depends on
/// `offsets[2i + 1]..offsets[2i + 2]`.
pub(crate) struct LinkLayout {
    targets: Box<[u32]>,
    offsets: Box<[u32]>,
    owners: Box<[u32]>,
}

impl LinkLayout {
    pub(crate) fn new(pins: &[TemplatePin]) -> Self {
        let mut targets = Vec::with_capacity(
            pins.iter()
                .map(|pin| pin.connected_to.len() + pin.depends_on.len())
                .sum(),
        );
        let mut offsets = Vec::with_capacity(2 * pins.len() + 1);
        offsets.push(0);
        for pin in pins {
            targets.extend_from_slice(&pin.connected_to);
            offsets.push(targets.len() as u32);
            targets.extend_from_slice(&pin.depends_on);
            offsets.push(targets.len() as u32);
        }
        Self {
            targets: targets.into_boxed_slice(),
            offsets: offsets.into_boxed_slice(),
            owners: pins.iter().map(|pin| pin.owner_node).collect(),
        }
    }
}

/// The links of one run's pins: built once, after every pin and node of the run exists.
pub(crate) struct RunLinks {
    layout: Arc<LinkLayout>,
    pins: OnceLock<Box<[Weak<InternalPin>]>>,
    nodes: OnceLock<Box<[Weak<InternalNode>]>>,
}

impl RunLinks {
    pub(crate) fn new(layout: Arc<LinkLayout>) -> Self {
        Self {
            layout,
            pins: OnceLock::new(),
            nodes: OnceLock::new(),
        }
    }

    pub(crate) fn link_pins(&self, pins: &[Arc<InternalPin>]) {
        let _ = self.pins.set(
            self.layout
                .targets
                .iter()
                .map(|&target| Arc::downgrade(&pins[target as usize]))
                .collect(),
        );
    }

    pub(crate) fn link_nodes(&self, nodes: &[Arc<InternalNode>]) {
        let _ = self.nodes.set(nodes.iter().map(Arc::downgrade).collect());
    }

    fn links(&self, at: usize) -> &[Weak<InternalPin>] {
        let Some(pins) = self.pins.get() else {
            return &[];
        };
        &pins[self.layout.offsets[at] as usize..self.layout.offsets[at + 1] as usize]
    }

    fn node(&self, pin: u32) -> Option<&Weak<InternalNode>> {
        let owner = self.layout.owners[pin as usize];
        if owner == NONE_IDX {
            return None;
        }
        self.nodes.get()?.get(owner as usize)
    }
}

/// A pin's value as its writer wrote it, and its JSON view once a JSON reader needed it.
#[derive(Debug)]
struct PinValue {
    cell: Cell,
    json: OnceLock<Arc<Value>>,
}

impl PinValue {
    fn new(cell: Cell) -> Self {
        Self {
            cell,
            json: OnceLock::new(),
        }
    }

    /// The JSON view: the value itself when JSON was written, built once otherwise.
    fn json(&self) -> Arc<Value> {
        match &self.cell {
            Cell::Json(value) => value.clone(),
            typed => self.json.get_or_init(|| Arc::new(typed.to_json())).clone(),
        }
    }
}

impl InternalPin {
    /// Create a new InternalPin from a Pin definition.
    /// Graph connections (connected_to, depends_on, node) must be set via init_* methods.
    pub fn new(pin: &Pin, layer_pin: bool) -> Self {
        let default_value = pin
            .default_value
            .as_ref()
            .and_then(|v| flow_like_types::json::from_slice::<Value>(v).ok())
            .filter(|value| pin.data_type != VariableType::Geometry || !value.is_null())
            .map(Arc::new);
        Self {
            id: Arc::from(pin.id.as_str()),
            name: Arc::from(pin.name.as_str()),
            pin_type: pin.pin_type.clone(),
            data_type: pin.data_type.clone(),
            value_type: pin.value_type.clone(),
            schema: pin.schema.as_deref().map(Arc::from),
            has_default: pin.default_value.is_some()
                && (pin.data_type != VariableType::Geometry || default_value.is_some()),
            default_value,
            layer_pin,
            sensitive: pin.is_sensitive(),
            index: pin.index,
            links: PinLinks::Own(Box::default()),
            value: RwLock::new(None),
        }
    }

    /// Pin `index` of the run whose links `graph` holds: every field is a cheap Arc clone,
    /// with no string copies and no JSON parsing.
    pub(crate) fn from_template(pin: &TemplatePin, graph: Arc<RunLinks>, index: u32) -> Self {
        Self {
            id: pin.id.clone(),
            name: pin.name.clone(),
            pin_type: pin.pin_type.clone(),
            data_type: pin.data_type.clone(),
            value_type: pin.value_type.clone(),
            schema: pin.schema.clone(),
            has_default: pin.default_value.is_some(),
            default_value: pin.default_value.clone(),
            layer_pin: pin.layer_pin,
            sensitive: pin.sensitive,
            index: pin.index,
            links: PinLinks::Run { graph, pin: index },
            value: RwLock::new(None),
        }
    }

    // === One-time initialization of a pin built on its own; a run pin's graph sets its links ===

    fn own_links(&self) -> Option<&OwnLinks> {
        match &self.links {
            PinLinks::Own(own) => Some(own),
            PinLinks::Run { .. } => {
                debug_assert!(
                    false,
                    "pin {} takes its links from its run graph",
                    self.id()
                );
                None
            }
        }
    }

    /// Set the parent node reference (can only be called once)
    pub fn init_node(&self, node: Weak<InternalNode>) {
        if let Some(own) = self.own_links() {
            let _ = own.node.set(node);
        }
    }

    /// Set the connected_to pins (can only be called once)
    pub fn init_connected_to(&self, pins: Vec<Weak<InternalPin>>) {
        if let Some(own) = self.own_links() {
            let _ = own.connected_to.set(pins);
        }
    }

    /// Set the depends_on pins (can only be called once)
    pub fn init_depends_on(&self, pins: Vec<Weak<InternalPin>>) {
        if let Some(own) = self.own_links() {
            let _ = own.depends_on.set(pins);
        }
    }

    // === Accessors for graph structure (returns empty slice if not initialized) ===

    /// Get the parent node
    #[inline]
    pub fn node(&self) -> Option<&Weak<InternalNode>> {
        match &self.links {
            PinLinks::Own(own) => own.node.get(),
            PinLinks::Run { graph, pin } => graph.node(*pin),
        }
    }

    /// Get connected pins
    #[inline]
    pub fn connected_to(&self) -> &[Weak<InternalPin>] {
        match &self.links {
            PinLinks::Own(own) => own.connected_to.get().map_or(&[], Vec::as_slice),
            PinLinks::Run { graph, pin } => graph.links(2 * *pin as usize),
        }
    }

    /// Get dependency pins
    #[inline]
    pub fn depends_on(&self) -> &[Weak<InternalPin>] {
        match &self.links {
            PinLinks::Own(own) => own.depends_on.get().map_or(&[], Vec::as_slice),
            PinLinks::Run { graph, pin } => graph.links(2 * *pin as usize + 1),
        }
    }

    /// Reset value for re-execution
    pub async fn reset(&self) {
        *self.value.write() = None;
    }

    // === Value access (the only operations needing synchronization) ===

    /// Set the runtime value
    #[inline]
    pub async fn set_value(&self, value: Value) {
        self.set_cell(Cell::from(value));
    }

    #[inline]
    pub fn set_shared_value(&self, value: Arc<Value>) {
        self.set_cell(Cell::Json(value));
    }

    /// Stores `cell` as written. JSON readers get its JSON view, built on their first read.
    #[inline]
    pub fn set_cell(&self, cell: Cell) {
        *self.value.write() = Some(PinValue::new(cell));
    }

    /// The value as its writer wrote it.
    #[inline]
    pub fn get_cell(&self) -> Option<Cell> {
        self.value.read().as_ref().map(|value| value.cell.clone())
    }

    pub fn validate_value(&self, value: &Value) -> flow_like_types::Result<()> {
        crate::flow::variable::validate_typed_value(
            &self.data_type,
            &self.value_type,
            self.schema.as_deref(),
            value,
        )
    }

    /// Get value deserialized to type T
    pub async fn get_value<T: DeserializeOwned>(&self) -> Option<T> {
        let value = self.get_shared_value()?;
        T::deserialize(value.as_ref()).ok()
    }

    /// Get raw value clone
    #[inline]
    pub async fn get_raw_value(&self) -> Option<Value> {
        self.get_shared_value().map(Arc::unwrap_or_clone)
    }

    /// The value's JSON view without copying it.
    #[inline]
    pub fn get_shared_value(&self) -> Option<Arc<Value>> {
        self.value.read().as_ref().map(PinValue::json)
    }

    /// Check if value is set
    #[inline]
    pub async fn has_value(&self) -> bool {
        self.holds_value()
    }

    /// Whether a value is set, without building its JSON view.
    #[inline]
    pub fn holds_value(&self) -> bool {
        self.value.read().is_some()
    }

    // === Graph traversal (lock-free since graph is immutable) ===

    /// Get all nodes connected through this pin's outputs
    pub fn get_connected_nodes(&self) -> Vec<Arc<InternalNode>> {
        let mut result = Vec::new();
        let mut node_ids = HashSet::new();
        let mut visited_pins: HashSet<*const InternalPin> = HashSet::new();
        let mut stack: Vec<Arc<InternalPin>> = Vec::new();

        // Seed with directly connected pins
        for weak in self.connected_to() {
            if let Some(p) = weak.upgrade() {
                stack.push(p);
            }
        }

        while let Some(pin_arc) = stack.pop() {
            let pin_ptr = Arc::as_ptr(&pin_arc);
            if !visited_pins.insert(pin_ptr) {
                continue;
            }

            if let Some(node_weak) = pin_arc.node() {
                if let Some(node_arc) = node_weak.upgrade() {
                    let id = node_arc.node_id();
                    if node_ids.insert(id.to_string()) {
                        result.push(node_arc);
                    }
                }
            } else {
                // Layer pin - follow through
                for next in pin_arc.connected_to() {
                    if let Some(next_arc) = next.upgrade() {
                        stack.push(next_arc);
                    }
                }
            }
        }

        result
    }

    /// Get all nodes this pin depends on
    pub fn get_dependent_nodes(&self) -> Vec<Arc<InternalNode>> {
        let deps = self.depends_on();
        let seed = deps.len();
        let mut result = Vec::with_capacity(seed);
        let mut node_ids = HashSet::with_capacity(seed * 2);
        let mut visited_pins: HashSet<*const InternalPin> = HashSet::with_capacity(seed * 4);
        let mut stack: Vec<Arc<InternalPin>> = Vec::with_capacity(seed);

        for weak in deps {
            if let Some(p) = weak.upgrade() {
                stack.push(p);
            }
        }

        while let Some(pin_arc) = stack.pop() {
            let pin_ptr = Arc::as_ptr(&pin_arc);
            if !visited_pins.insert(pin_ptr) {
                continue;
            }

            if let Some(node_weak) = pin_arc.node() {
                if let Some(node_arc) = node_weak.upgrade() {
                    let id = node_arc.node_id();
                    if node_ids.insert(id.to_string()) {
                        result.push(node_arc);
                    }
                }
            } else {
                // Layer pin - follow through
                for next in pin_arc.depends_on() {
                    if let Some(next_arc) = next.upgrade() {
                        stack.push(next_arc);
                    }
                }
            }
        }

        result
    }

    /// Get both connected and dependent nodes
    pub fn get_connected_and_dependent_nodes(&self) -> Vec<Arc<InternalNode>> {
        let mut connected = self.get_connected_nodes();
        let dependent = self.get_dependent_nodes();
        connected.extend(dependent);
        connected
    }

    /// Check if this pin's parent node is pure (lock-free)
    pub fn is_pure(&self) -> bool {
        if let Some(node) = self.node()
            && let Some(internal_node) = node.upgrade()
        {
            return internal_node.is_pure_cached();
        }
        // Pins without a parent (layer pins) report as pure
        true
    }

    // === Cached metadata accessors (lock-free) ===

    #[inline]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[inline]
    pub fn pin_type(&self) -> &PinType {
        &self.pin_type
    }

    #[inline]
    pub fn data_type(&self) -> &VariableType {
        &self.data_type
    }

    #[inline]
    pub fn has_default(&self) -> bool {
        self.has_default
    }
}
