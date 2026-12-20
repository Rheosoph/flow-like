use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

use ahash::AHashSet;
use flow_like_types::Value;

use super::cell::Cell;
use super::execution::internal_pin::InternalPin;

/// Hasher for sets that live for one node execution. Keys are node ids and pointers inside
/// a run, so seeding from the process RNG on every construction buys nothing.
#[inline]
pub(crate) fn execution_hasher() -> ahash::RandomState {
    ahash::RandomState::with_seeds(
        0x243f_6a88_85a3_08d3,
        0x1319_8a2e_0370_7344,
        0xa409_3822_299f_31d0,
        0x082e_fa98_ec4e_6c89,
    )
}

#[inline]
pub(crate) fn execution_set<T>() -> AHashSet<T> {
    AHashSet::with_hasher(execution_hasher())
}

/// A recursion guard: the node ids one exec path has run, a handful per trigger.
#[inline]
pub(crate) fn guard_set() -> AHashSet<String> {
    AHashSet::with_capacity_and_hasher(8, execution_hasher())
}

/// A pointer-keyed set that stays on the stack for the few keys one dependency walk sees.
pub(crate) struct InlineKeySet<const N: usize> {
    inline: [usize; N],
    len: usize,
    overflow: Option<AHashSet<usize>>,
}

impl<const N: usize> InlineKeySet<N> {
    #[inline]
    pub(crate) fn new() -> Self {
        Self {
            inline: [0; N],
            len: 0,
            overflow: None,
        }
    }

    #[inline]
    pub(crate) fn contains(&self, key: usize) -> bool {
        match &self.overflow {
            Some(overflow) => overflow.contains(&key),
            None => self.inline[..self.len].contains(&key),
        }
    }

    #[inline]
    pub(crate) fn insert(&mut self, key: usize) -> bool {
        if let Some(overflow) = &mut self.overflow {
            return overflow.insert(key);
        }
        if self.inline[..self.len].contains(&key) {
            return false;
        }
        if self.len < N {
            self.inline[self.len] = key;
            self.len += 1;
            return true;
        }
        let mut overflow = AHashSet::with_capacity_and_hasher(N * 2, execution_hasher());
        overflow.extend(self.inline);
        let inserted = overflow.insert(key);
        self.overflow = Some(overflow);
        inserted
    }

    pub(crate) fn keys(&self) -> Vec<usize> {
        match &self.overflow {
            Some(overflow) => overflow.iter().copied().collect(),
            None => self.inline[..self.len].to_vec(),
        }
    }

    #[inline]
    pub(crate) fn remove(&mut self, key: usize) {
        if let Some(overflow) = &mut self.overflow {
            overflow.remove(&key);
            return;
        }
        if let Some(position) = self.inline[..self.len].iter().position(|k| *k == key) {
            self.inline.swap(position, self.len - 1);
            self.len -= 1;
        }
    }
}

/// Tracks the small pin chains seen in normal execution without allocating.
///
/// The hash set is created only when a chain exceeds the inline capacity.
pub(crate) struct InlineVisitedPins<const N: usize> {
    inline: [usize; N],
    len: usize,
    overflow: Option<AHashSet<usize>>,
}

impl<const N: usize> InlineVisitedPins<N> {
    #[inline]
    pub(crate) fn new() -> Self {
        Self {
            inline: [0; N],
            len: 0,
            overflow: None,
        }
    }

    #[inline]
    pub(crate) fn insert(&mut self, pin: &Arc<InternalPin>) -> bool {
        let key = Arc::as_ptr(pin) as usize;

        if let Some(overflow) = &mut self.overflow {
            return overflow.insert(key);
        }

        if self.inline[..self.len].contains(&key) {
            return false;
        }

        if self.len < N {
            self.inline[self.len] = key;
            self.len += 1;
            return true;
        }

        let mut overflow = AHashSet::with_capacity(N.saturating_mul(2).max(1));
        overflow.extend(self.inline);
        let inserted = overflow.insert(key);
        self.overflow = Some(overflow);
        inserted
    }
}

pub async fn evaluate_pin_value_reference(pin: Arc<InternalPin>) -> flow_like_types::Result<Value> {
    evaluate_pin_shared_reference(pin)
        .await
        .map(Arc::unwrap_or_clone)
}

/// `evaluate_pin_value_reference` without copying the value out of its cell.
pub async fn evaluate_pin_shared_reference(
    pin: Arc<InternalPin>,
) -> flow_like_types::Result<Arc<Value>> {
    let mut current_pin = pin;
    let mut geometry_contracts = Vec::new();
    let mut visited_pins = InlineVisitedPins::<16>::new();

    loop {
        if current_pin.data_type == super::variable::VariableType::Geometry {
            geometry_contracts.push(current_pin.clone());
        }
        // Check for circular dependencies
        if !visited_pins.insert(&current_pin) {
            return Err(flow_like_types::anyhow!(
                "Detected circular dependency in pin chain"
            ));
        }

        // Case 1: Pin has a value - directly return from here
        if let Some(value) = current_pin.get_shared_value() {
            return validate_geometry_pin_chain(value, &geometry_contracts);
        }

        // Case 2: Pin depends on another pin
        let deps = current_pin.depends_on();
        if let Some(first_dep) = deps.first()
            && let Some(dep_pin) = first_dep.upgrade()
        {
            current_pin = dep_pin;
            continue;
        }

        // Case 3: Use default value if available
        if let Some(default_value) = &current_pin.default_value {
            return validate_geometry_pin_chain(default_value.clone(), &geometry_contracts);
        }

        // Case 4: No value found
        return Err(flow_like_types::anyhow!(
            "Pin '{}' has no value, dependencies, or default value",
            current_pin.name()
        ));
    }
}

pub async fn evaluate_pin_value_weak(
    pin: &Weak<InternalPin>,
    overrides: &Option<BTreeMap<String, Arc<Value>>>,
) -> flow_like_types::Result<Value> {
    let pin = pin
        .upgrade()
        .ok_or_else(|| flow_like_types::anyhow!("Pin is not set"))?;
    evaluate_pin_value(pin, overrides).await
}

pub async fn evaluate_pin_value(
    pin: Arc<InternalPin>,
    overrides: &Option<BTreeMap<String, Arc<Value>>>,
) -> flow_like_types::Result<Value> {
    evaluate_pin_value_borrowed(pin, overrides.as_ref()).await
}

/// Evaluate a pin without copying its function scope's overrides.
/// An empty active scope still follows dependencies before reading shared values.
pub async fn evaluate_pin_value_borrowed(
    pin: Arc<InternalPin>,
    overrides: Option<&BTreeMap<String, Arc<Value>>>,
) -> flow_like_types::Result<Value> {
    evaluate_pin_shared(pin, overrides)
        .await
        .map(Arc::unwrap_or_clone)
}

/// Resolve a pin to the value cell it reads, without copying the value.
pub async fn evaluate_pin_shared(
    pin: Arc<InternalPin>,
    overrides: Option<&BTreeMap<String, Arc<Value>>>,
) -> flow_like_types::Result<Arc<Value>> {
    resolve_pin_shared(pin, overrides)
}

/// [`evaluate_pin_shared`] for callers that cannot await: the read never waits.
pub fn resolve_pin_shared(
    pin: Arc<InternalPin>,
    overrides: Option<&BTreeMap<String, Arc<Value>>>,
) -> flow_like_types::Result<Arc<Value>> {
    if let Some(value) = resolve_short_chain(&pin, overrides) {
        return Ok(value);
    }
    resolve_pin_chain(pin, overrides)
}

/// The value a pin reads as its writer wrote it: [`resolve_pin_shared`]'s chain, returning a
/// typed cell where one is stored and the JSON otherwise.
pub fn resolve_pin_cell(
    pin: Arc<InternalPin>,
    overrides: Option<&BTreeMap<String, Arc<Value>>>,
) -> flow_like_types::Result<Cell> {
    if let Some(cell) = short_chain(&pin, overrides, InternalPin::get_cell, |value| {
        Cell::Json(value.clone())
    }) {
        return Ok(cell);
    }
    resolve_pin_chain(pin, overrides).map(Cell::Json)
}

fn resolve_short_chain(
    pin: &Arc<InternalPin>,
    overrides: Option<&BTreeMap<String, Arc<Value>>>,
) -> Option<Arc<Value>> {
    short_chain(pin, overrides, InternalPin::get_shared_value, Arc::clone)
}

/// `resolve_pin_shared` for the common chain: a few pins, no geometry contract, a value
/// found. `stored` reads a pin's value, `shared` takes an override or a default. Walked
/// without cycle tracking; `None` hands the pin to the full walk, which reports cycles and
/// missing values.
fn short_chain<T>(
    pin: &Arc<InternalPin>,
    overrides: Option<&BTreeMap<String, Arc<Value>>>,
    stored: impl Fn(&InternalPin) -> Option<T>,
    shared: impl Fn(&Arc<Value>) -> T,
) -> Option<T> {
    const SHORT_CHAIN: usize = 8;
    let mut current_pin = pin.clone();
    for _ in 0..SHORT_CHAIN {
        if current_pin.data_type == super::variable::VariableType::Geometry {
            return None;
        }
        if let Some(found_override) = overrides.and_then(|map| map.get(current_pin.id())) {
            return Some(shared(found_override));
        }
        if overrides.is_none()
            && let Some(value) = stored(&current_pin)
        {
            return Some(value);
        }
        match current_pin
            .depends_on()
            .first()
            .and_then(|dep| dep.upgrade())
        {
            Some(dep_pin) => current_pin = dep_pin,
            None if overrides.is_some() => {
                return stored(&current_pin)
                    .or_else(|| current_pin.default_value.as_ref().map(&shared));
            }
            None => return current_pin.default_value.as_ref().map(&shared),
        }
    }
    None
}

fn resolve_pin_chain(
    pin: Arc<InternalPin>,
    overrides: Option<&BTreeMap<String, Arc<Value>>>,
) -> flow_like_types::Result<Arc<Value>> {
    let mut current_pin = pin;
    let mut geometry_contracts = Vec::new();
    let mut visited_pins = InlineVisitedPins::<16>::new();
    let has_overrides = overrides.is_some();

    loop {
        if current_pin.data_type == super::variable::VariableType::Geometry {
            geometry_contracts.push(current_pin.clone());
        }
        if !visited_pins.insert(&current_pin) {
            return Err(flow_like_types::anyhow!(
                "Detected circular dependency in pin chain"
            ));
        }

        // Check overrides first — they short-circuit the entire chain
        if let Some(found_override) = overrides.and_then(|map| map.get(current_pin.id())) {
            return validate_geometry_pin_chain(found_override.clone(), &geometry_contracts);
        }

        let deps = current_pin.depends_on();
        let has_deps = deps.first().and_then(|d| d.upgrade());

        // When overrides are active (inside a function context), prefer the
        // dependency chain over shared pin values. Shared pins may carry stale
        // data from previous invocations due to dual-write. Only fall back to
        // shared pin at leaf pins (no deps) where it's the sole value source.
        if !has_overrides && let Some(value) = current_pin.get_shared_value() {
            return validate_geometry_pin_chain(value, &geometry_contracts);
        }

        if let Some(dep_pin) = has_deps {
            current_pin = dep_pin;
            continue;
        }

        // Leaf pin — no dependency chain to follow. Use shared pin or default.
        if has_overrides && let Some(value) = current_pin.get_shared_value() {
            return validate_geometry_pin_chain(value, &geometry_contracts);
        }

        if let Some(default_value) = &current_pin.default_value {
            return validate_geometry_pin_chain(default_value.clone(), &geometry_contracts);
        }

        return Err(flow_like_types::anyhow!(
            "Pin '{}' has no value, dependencies, or default value",
            current_pin.name()
        ));
    }
}

fn validate_geometry_pin_chain(
    value: Arc<Value>,
    pins: &[Arc<InternalPin>],
) -> flow_like_types::Result<Arc<Value>> {
    for pin in pins {
        pin.validate_value(&value)?;
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, BTreeSet},
        sync::Arc,
    };

    use flow_like_types::{Value, json::json, tokio};

    use super::{
        InlineVisitedPins, evaluate_pin_value, evaluate_pin_value_borrowed,
        evaluate_pin_value_reference, resolve_pin_cell,
    };
    use crate::flow::{
        cell::Cell,
        execution::internal_pin::InternalPin,
        pin::{Pin, PinType, ValueType},
        variable::VariableType,
    };

    fn internal_pin(id: usize) -> Arc<InternalPin> {
        Arc::new(InternalPin::new(
            &Pin {
                id: format!("pin-{id}"),
                name: format!("pin-{id}"),
                friendly_name: String::new(),
                description: String::new(),
                pin_type: PinType::Input,
                data_type: VariableType::String,
                schema: None,
                value_type: ValueType::Normal,
                depends_on: BTreeSet::new(),
                connected_to: BTreeSet::new(),
                default_value: None,
                index: id as u16,
                options: None,
                value: None,
            },
            false,
        ))
    }

    #[tokio::test]
    async fn null_geometry_pin_defaults_are_unset_but_runtime_values_are_validated() {
        for value_type in [
            ValueType::Normal,
            ValueType::Array,
            ValueType::HashSet,
            ValueType::HashMap,
        ] {
            let mut node = crate::flow::node::Node::new("geo", "Geometry", "", "");
            let pin = node.add_input_pin("geometry", "Geometry", "", VariableType::Geometry);
            pin.set_value_type(value_type)
                .set_default_value(Some(Value::Null));
            let pin = Arc::new(InternalPin::new(pin, false));
            assert!(!pin.has_default());
            for error in [
                evaluate_pin_value(pin.clone(), &None).await.unwrap_err(),
                evaluate_pin_value_reference(pin.clone()).await.unwrap_err(),
            ] {
                assert!(error.to_string().contains("has no value"), "{error}");
            }
            pin.set_value(Value::Null).await;
            assert!(evaluate_pin_value(pin.clone(), &None).await.is_err());
            assert!(evaluate_pin_value_reference(pin).await.is_err());
        }
    }

    #[tokio::test]
    async fn geometry_input_validates_generic_sources_and_overrides() {
        use flow_like_types::geometry::{GeometryKind, marker};
        let source = internal_pin(0);
        let mut node = crate::flow::node::Node::new("geo", "Geometry", "", "");
        let pin = node.add_input_pin("point", "Point", "", VariableType::Geometry);
        pin.schema = Some(marker(GeometryKind::Point).into());
        let consumer = Arc::new(InternalPin::new(pin, false));
        consumer.init_depends_on(vec![Arc::downgrade(&source)]);
        let point = json!({"type":"Point","coordinates":[13.405,52.52]});
        source.set_value(point.clone()).await;
        assert_eq!(
            evaluate_pin_value(consumer.clone(), &None).await.unwrap(),
            point
        );
        source
            .set_value(json!({"type":"MultiPoint","coordinates":[]}))
            .await;
        assert!(
            evaluate_pin_value_reference(consumer.clone())
                .await
                .is_err()
        );
        let overrides = Some(BTreeMap::from([(
            source.id.to_string(),
            Arc::new(Value::Null),
        )]));
        assert!(
            evaluate_pin_value(consumer.clone(), &overrides)
                .await
                .is_err()
        );
        assert!(
            evaluate_pin_value_borrowed(consumer, overrides.as_ref())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn borrowed_overrides_preserve_empty_scopes_and_relay_precedence() {
        let source = internal_pin(0);
        let relay = internal_pin(1);
        let consumer = internal_pin(2);
        relay.init_depends_on(vec![Arc::downgrade(&source)]);
        consumer.init_depends_on(vec![Arc::downgrade(&relay)]);
        source.set_value(json!("source")).await;
        relay.set_value(json!("stale relay")).await;
        consumer.set_value(json!("stale consumer")).await;

        let scopes = [
            (None, json!("stale consumer")),
            (Some(BTreeMap::new()), json!("source")),
            (
                Some(BTreeMap::from([(
                    source.id().to_string(),
                    Arc::new(json!("scoped source")),
                )])),
                json!("scoped source"),
            ),
            (
                Some(BTreeMap::from([
                    (source.id().to_string(), Arc::new(json!("scoped source"))),
                    (relay.id().to_string(), Arc::new(json!("scoped relay"))),
                ])),
                json!("scoped relay"),
            ),
        ];
        for (scope, expected) in scopes {
            assert_eq!(
                evaluate_pin_value_borrowed(consumer.clone(), scope.as_ref())
                    .await
                    .unwrap(),
                expected
            );
            assert_eq!(
                evaluate_pin_value(consumer.clone(), &scope).await.unwrap(),
                expected
            );
        }
    }

    #[test]
    fn inline_visited_pins_allocates_only_after_capacity() {
        let pins: Vec<_> = (0..17).map(internal_pin).collect();
        let mut visited = InlineVisitedPins::<16>::new();

        for pin in pins.iter().take(16) {
            assert!(visited.insert(pin));
        }
        assert!(visited.overflow.is_none());
        assert!(!visited.insert(&pins[0]));

        assert!(visited.insert(&pins[16]));
        assert!(visited.overflow.is_some());
        assert!(!visited.insert(&pins[16]));
        assert!(!visited.insert(&pins[0]));
    }

    #[tokio::test]
    async fn evaluation_detects_cycles_after_inline_capacity() {
        let pins: Vec<_> = (0..17).map(internal_pin).collect();
        for (index, pin) in pins.iter().enumerate() {
            let next = (index + 1) % pins.len();
            pin.init_depends_on(vec![Arc::downgrade(&pins[next])]);
        }

        let error = evaluate_pin_value(pins[0].clone(), &None)
            .await
            .expect_err("cycle must be rejected");
        assert!(error.to_string().contains("circular dependency"));

        let error = evaluate_pin_value_reference(pins[0].clone())
            .await
            .expect_err("cycle must be rejected");
        assert!(error.to_string().contains("circular dependency"));
    }

    /// The shared cell is the only value source a loop pin has once the reader walks
    /// past its own pin, so a loop that publishes iterations there alone is visible to
    /// every branch sharing the graph. Mirroring into the scope is what keeps a nested
    /// loop's iteration private, and this is the resolution rule that makes it work.
    #[tokio::test]
    async fn an_active_scope_shadows_the_shared_cell_at_the_source_pin() {
        let source = internal_pin(0);
        let consumer = internal_pin(1);
        consumer.init_depends_on(vec![Arc::downgrade(&source)]);
        source.set_value(json!("shared")).await;

        let unscoped = evaluate_pin_value(consumer.clone(), &None)
            .await
            .expect("shared cell resolves without a scope");
        assert_eq!(unscoped, json!("shared"));

        let scope = Some(BTreeMap::from([(
            source.id.to_string(),
            Arc::new(json!("scoped")),
        )]));
        let scoped = evaluate_pin_value(consumer, &scope)
            .await
            .expect("scope resolves through the dependency chain");
        assert_eq!(scoped, json!("scoped"));
    }

    #[tokio::test]
    async fn typed_cells_reach_cell_readers_as_written_and_json_readers_as_json() {
        let source = internal_pin(0);
        let consumer = internal_pin(1);
        consumer.init_depends_on(vec![Arc::downgrade(&source)]);
        source.set_cell(Cell::F64s(Arc::new(vec![1.5, 2.0])));

        let cell = resolve_pin_cell(consumer.clone(), None).unwrap();
        assert!(matches!(cell, Cell::F64s(_)), "{cell:?}");
        assert_eq!(
            evaluate_pin_value(consumer.clone(), &None).await.unwrap(),
            json!([1.5, 2.0])
        );
        assert_eq!(
            source.get_value::<Vec<f32>>().await,
            Some(vec![1.5f32, 2.0])
        );
        assert!(Arc::ptr_eq(
            &source.get_shared_value().unwrap(),
            &source.get_shared_value().unwrap()
        ));

        let empty = BTreeMap::new();
        assert!(matches!(
            resolve_pin_cell(consumer.clone(), Some(&empty)).unwrap(),
            Cell::F64s(_)
        ));
        let scope = BTreeMap::from([(source.id.to_string(), Arc::new(json!(3)))]);
        let scoped = resolve_pin_cell(consumer.clone(), Some(&scope)).unwrap();
        assert!(
            matches!(&scoped, Cell::Json(value) if **value == json!(3)),
            "{scoped:?}"
        );

        source.set_value(json!({"a": 1})).await;
        assert!(matches!(
            resolve_pin_cell(consumer, None).unwrap(),
            Cell::Json(_)
        ));
    }
}
