use flow_like_storage::files::store::FlowLikeStore;
#[cfg(feature = "flow-runtime")]
use flow_like_storage::lance::session::Session as LanceSession;
#[cfg(feature = "flow-runtime")]
use flow_like_storage::lancedb::connection::ConnectBuilder;
#[cfg(any(feature = "flow-runtime", test))]
use flow_like_storage::object_store::path::Path;
use flow_like_types::Ok;
#[cfg(feature = "flow-metadata")]
use flow_like_types::sync::DashMap;
use flow_like_types::sync::{Mutex, RwLock};
#[cfg(feature = "flow-runtime")]
use flow_like_types::tokio_util::sync::CancellationToken;
use serde::{Deserialize, Serialize};
#[cfg(feature = "flow-metadata")]
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(feature = "flow-metadata")]
use std::sync::Weak;
#[cfg(feature = "flow-runtime")]
use std::time::Instant;

#[cfg(feature = "flow-runtime")]
use crate::flow::event::Event;
#[cfg(feature = "flow-metadata")]
use crate::flow::execution::ExecutionEnvironment;
#[cfg(feature = "flow-runtime")]
use crate::flow::execution::{LogMeta, log::LogMessage};

#[cfg(feature = "flow-metadata")]
use crate::flow::board::BoardCell;
#[cfg(feature = "flow-metadata")]
use crate::flow::node::Node;
#[cfg(feature = "flow-metadata")]
use crate::flow::node::NodeLogic;

#[cfg(feature = "model")]
use crate::models::custom_bit_relay::CustomBitRelay;
#[cfg(feature = "model")]
use crate::models::device::{
    DeviceModelConnector, DeviceModelProbe, Interaction, LocalModelRouter,
};
#[cfg(feature = "model")]
use crate::models::embedding_factory::EmbeddingFactory;
#[cfg(feature = "model")]
use crate::models::llm::ModelFactory;
#[cfg(feature = "bit")]
use crate::utils::download_manager::DownloadManager;
#[cfg(feature = "model")]
use crate::utils::execute::RuntimeLocator;
use crate::utils::http::HTTPClient;
#[cfg(feature = "model")]
use flow_like_model_provider::egress::ProviderEgress;
#[cfg(feature = "model")]
use flow_like_model_provider::provider::ModelProviderConfiguration;

#[derive(Clone, Default)]
pub struct FlowLikeStores {
    pub bits_store: Option<FlowLikeStore>,
    pub user_store: Option<FlowLikeStore>,
    pub app_storage_store: Option<FlowLikeStore>,
    pub app_meta_store: Option<FlowLikeStore>,
    pub temporary_store: Option<FlowLikeStore>,
    pub log_store: Option<FlowLikeStore>,
}

#[cfg(feature = "flow-runtime")]
pub type DatabaseFuture<T> = std::pin::Pin<
    Box<dyn std::future::Future<Output = flow_like_types::Result<T>> + Send + 'static>,
>;

#[cfg(feature = "flow-runtime")]
pub type DatabaseStoreDecorator = Arc<
    dyn Fn(
            Path,
            flow_like_storage::databases::vector::lancedb::LanceDBVectorStore,
        )
            -> DatabaseFuture<flow_like_storage::databases::vector::lancedb::LanceDBVectorStore>
        + Send
        + Sync,
>;

#[cfg(feature = "flow-runtime")]
pub type DatabaseTableNames = Arc<dyn Fn(Path) -> DatabaseFuture<Vec<String>> + Send + Sync>;

#[cfg(feature = "flow-runtime")]
pub type DatabaseTableIsManaged = Arc<dyn Fn(&Path, &str) -> bool + Send + Sync>;

#[cfg(feature = "flow-runtime")]
pub type DatabaseTableNotice = Arc<dyn Fn(&Path, &str) -> Option<String> + Send + Sync>;

#[derive(Clone)]
pub struct FlowLikeCallbacks {
    /// Optional logical database adapter. Hosts own its durability and local view.
    #[cfg(feature = "flow-runtime")]
    pub decorate_database: Option<DatabaseStoreDecorator>,
    #[cfg(feature = "flow-runtime")]
    pub database_table_names: Option<DatabaseTableNames>,
    #[cfg(feature = "flow-runtime")]
    pub database_table_is_managed: Option<DatabaseTableIsManaged>,
    /// Host warning that Open Database logs for a table, e.g. a stale offline copy.
    #[cfg(feature = "flow-runtime")]
    pub database_table_notice: Option<DatabaseTableNotice>,
    #[cfg(feature = "flow-runtime")]
    pub build_project_database: Option<Arc<dyn (Fn(Path) -> ConnectBuilder) + Send + Sync>>,
    #[cfg(feature = "flow-runtime")]
    pub build_user_database: Option<Arc<dyn (Fn(Path) -> ConnectBuilder) + Send + Sync>>,
    #[cfg(feature = "flow-runtime")]
    pub build_logs_database: Option<Arc<dyn (Fn(Path) -> ConnectBuilder) + Send + Sync>>,
    /// Default write options for LanceDB. Android overrides these to add its object store wrapper.
    #[cfg(feature = "flow-runtime")]
    pub lance_write_options: Option<flow_like_storage::lancedb::table::WriteOptions>,
    /// Commits cloud runs' table appends in groups through the API. Unset on desktop and local runs.
    #[cfg(feature = "flow-runtime")]
    pub append_committer:
        Option<Arc<dyn flow_like_storage::databases::vector::append_commit::AppendCommitter>>,
    /// Where finished runs record their summary row. Hosts that report runs
    /// elsewhere (the cloud executor) leave this unset.
    pub run_index: Option<Arc<dyn crate::flow::execution::run_index::RunIndex>>,
}

impl Default for FlowLikeCallbacks {
    fn default() -> Self {
        Self {
            #[cfg(feature = "flow-runtime")]
            decorate_database: None,
            #[cfg(feature = "flow-runtime")]
            database_table_names: None,
            #[cfg(feature = "flow-runtime")]
            database_table_is_managed: None,
            #[cfg(feature = "flow-runtime")]
            database_table_notice: None,
            #[cfg(feature = "flow-runtime")]
            build_project_database: None,
            #[cfg(feature = "flow-runtime")]
            build_user_database: None,
            #[cfg(feature = "flow-runtime")]
            build_logs_database: None,
            #[cfg(feature = "flow-runtime")]
            lance_write_options: Some(
                flow_like_storage::lancedb_write_options::default_write_options(),
            ),
            #[cfg(feature = "flow-runtime")]
            append_committer: None,
            run_index: None,
        }
    }
}

#[derive(Clone, Default)]
pub struct FlowLikeConfig {
    pub stores: FlowLikeStores,
    pub callbacks: FlowLikeCallbacks,
}

impl FlowLikeConfig {
    #[cfg(feature = "flow-runtime")]
    pub fn register_database_decorator(&mut self, callback: DatabaseStoreDecorator) {
        self.callbacks.decorate_database = Some(callback);
    }

    #[cfg(feature = "flow-runtime")]
    pub fn register_database_table_names(&mut self, callback: DatabaseTableNames) {
        self.callbacks.database_table_names = Some(callback);
    }

    #[cfg(feature = "flow-runtime")]
    pub fn register_database_table_is_managed(&mut self, callback: DatabaseTableIsManaged) {
        self.callbacks.database_table_is_managed = Some(callback);
    }

    #[cfg(feature = "flow-runtime")]
    pub fn register_database_table_notice(&mut self, callback: DatabaseTableNotice) {
        self.callbacks.database_table_notice = Some(callback);
    }

    pub fn new() -> Self {
        FlowLikeConfig {
            callbacks: FlowLikeCallbacks::default(),
            stores: FlowLikeStores::default(),
        }
    }

    pub fn with_default_store(store: FlowLikeStore) -> Self {
        FlowLikeConfig {
            callbacks: FlowLikeCallbacks::default(),
            stores: FlowLikeStores {
                app_storage_store: Some(store.clone()),
                app_meta_store: Some(store.clone()),
                bits_store: Some(store.clone()),
                user_store: Some(store.clone()),
                temporary_store: Some(store.clone()),
                log_store: Some(store),
            },
        }
    }

    pub fn register_app_storage_store(&mut self, store: FlowLikeStore) {
        self.stores.app_storage_store = Some(store);
    }

    pub fn register_app_meta_store(&mut self, store: FlowLikeStore) {
        self.stores.app_meta_store = Some(store);
    }

    pub fn register_user_store(&mut self, store: FlowLikeStore) {
        self.stores.user_store = Some(store);
    }

    pub fn register_bits_store(&mut self, store: FlowLikeStore) {
        self.stores.bits_store = Some(store);
    }

    pub fn register_temporary_store(&mut self, store: FlowLikeStore) {
        self.stores.temporary_store = Some(store);
    }

    pub fn register_log_store(&mut self, store: FlowLikeStore) {
        self.stores.log_store = Some(store);
    }

    #[cfg(feature = "flow-runtime")]
    pub fn register_build_project_database(
        &mut self,
        callback: Arc<dyn (Fn(Path) -> ConnectBuilder) + Send + Sync>,
    ) {
        self.callbacks.build_project_database = Some(callback);
    }

    #[cfg(feature = "flow-runtime")]
    pub fn register_build_user_database(
        &mut self,
        callback: Arc<dyn (Fn(Path) -> ConnectBuilder) + Send + Sync>,
    ) {
        self.callbacks.build_user_database = Some(callback);
    }

    #[cfg(feature = "flow-runtime")]
    pub fn register_build_logs_database(
        &mut self,
        callback: Arc<dyn (Fn(Path) -> ConnectBuilder) + Send + Sync>,
    ) {
        self.callbacks.build_logs_database = Some(callback);
    }

    #[cfg(feature = "flow-runtime")]
    pub fn register_lance_write_options(
        &mut self,
        options: flow_like_storage::lancedb::table::WriteOptions,
    ) {
        self.callbacks.lance_write_options = Some(options);
    }

    #[cfg(feature = "flow-runtime")]
    pub fn register_append_committer(
        &mut self,
        committer: Arc<dyn flow_like_storage::databases::vector::append_commit::AppendCommitter>,
    ) {
        self.callbacks.append_committer = Some(committer);
    }

    pub fn register_run_index(
        &mut self,
        index: Arc<dyn crate::flow::execution::run_index::RunIndex>,
    ) {
        self.callbacks.run_index = Some(index);
    }
}

#[cfg(feature = "flow-metadata")]
#[derive(Default, Clone)]
pub struct FlowNodeRegistryInner {
    pub registry: HashMap<String, (Node, Arc<dyn NodeLogic>)>,
    /// Cached [`Self::fingerprint`]; reset by `insert` so any mutation
    /// invalidates it.
    fingerprint_cell: std::sync::OnceLock<[u8; 32]>,
    /// Cached [`Self::get_nodes_shared`]; reset by `insert` alongside the
    /// fingerprint.
    nodes_cell: std::sync::OnceLock<Arc<Vec<Node>>>,
}

#[cfg(feature = "flow-metadata")]
impl FlowNodeRegistryInner {
    pub fn new(size: usize) -> Self {
        FlowNodeRegistryInner {
            registry: HashMap::with_capacity(size),
            fingerprint_cell: std::sync::OnceLock::new(),
            nodes_cell: std::sync::OnceLock::new(),
        }
    }

    /// A registry seeded with an existing node map. The derived caches start empty, so callers
    /// outside this crate never have to know they exist.
    pub fn from_registry(registry: HashMap<String, (Node, Arc<dyn NodeLogic>)>) -> Self {
        FlowNodeRegistryInner {
            registry,
            fingerprint_cell: std::sync::OnceLock::new(),
            nodes_cell: std::sync::OnceLock::new(),
        }
    }

    pub fn insert(&mut self, mut node: Node, logic: Arc<dyn NodeLogic>) {
        node.ensure_flowscript_names();
        node.effects = crate::flow::assessment::catalog_effects(&node);
        self.registry.insert(node.name.clone(), (node, logic));
        self.fingerprint_cell = std::sync::OnceLock::new();
        self.nodes_cell = std::sync::OnceLock::new();
    }

    pub fn get_nodes(&self) -> Vec<Node> {
        self.registry.values().map(|node| node.0.clone()).collect()
    }

    /// The catalog as a shared snapshot. Callers that only read it — board hydration, command
    /// sanitization, sync snapshots — would otherwise clone every node definition per request.
    pub fn get_nodes_shared(&self) -> Arc<Vec<Node>> {
        self.nodes_cell
            .get_or_init(|| Arc::new(self.get_nodes()))
            .clone()
    }

    pub fn prepare(nodes: &Arc<Vec<Arc<dyn NodeLogic>>>) -> Self {
        let mut registry = FlowNodeRegistryInner {
            registry: HashMap::with_capacity(nodes.len()),
            fingerprint_cell: std::sync::OnceLock::new(),
            nodes_cell: std::sync::OnceLock::new(),
        };

        for logic in nodes.iter() {
            let node = logic.get_node();
            registry.insert(node, logic.clone());
        }

        registry
    }

    #[inline]
    pub fn get_node(&self, node_id: &str) -> flow_like_types::Result<Node> {
        self.get_node_ref(node_id).cloned()
    }

    /// Read trusted catalog metadata without copying the node's pin definitions.
    #[inline]
    pub(crate) fn get_node_ref(&self, node_id: &str) -> flow_like_types::Result<&Node> {
        let node = self.registry.get(node_id);
        match node {
            Some(node) => Ok(&node.0),
            None => Err(flow_like_types::anyhow!(
                "Node not found - Get Node: '{}'",
                node_id
            )),
        }
    }

    #[inline]
    pub fn instantiate(&self, node: &Node) -> flow_like_types::Result<Arc<dyn NodeLogic>> {
        let result = self.registry.get(&node.name);
        match result {
            Some(entry) => Ok(entry.1.clone()),
            None => Err(flow_like_types::anyhow!(
                "Node not found - Instancing: '{}' (id: {}, category: {})",
                node.name,
                node.id,
                node.category
            )),
        }
    }

    /// Identity of this registry for compiled-board artifacts: hash of every
    /// registered node type, its schema version, execution restriction, and
    /// the semantic hash of its catalog default node (name, display strings,
    /// full pin set). A compiled
    /// artifact built against a different fingerprint is recompiled instead of
    /// trusted, since its baked `on_update` output may not match the running
    /// catalog. The semantic hash also covers WASM nodes, whose `version` is
    /// often unset — a package update that changes pin definitions changes the
    /// fingerprint even without a version bump. `on_update` body changes with
    /// an identical `get_node` still require a node version bump.
    pub fn fingerprint(&self) -> [u8; 32] {
        *self.fingerprint_cell.get_or_init(|| {
            let mut entries: Vec<(&str, u32, u64, bool)> = self
                .registry
                .iter()
                .map(|(name, (node, _))| {
                    (
                        name.as_str(),
                        node.version.unwrap_or(u32::MAX),
                        node.semantic_hash(),
                        node.only_offline,
                    )
                })
                .collect();
            entries.sort_unstable();

            let mut hasher = blake3::Hasher::new();
            for (name, version, semantic, only_offline) in entries {
                hasher.update(name.as_bytes());
                hasher.update(&[0]);
                hasher.update(&version.to_le_bytes());
                hasher.update(&semantic.to_le_bytes());
                hasher.update(&[only_offline as u8]);
            }
            *hasher.finalize().as_bytes()
        })
    }

    /// [`Self::fingerprint`] narrowed to the named node types. Two registries agree on it
    /// exactly when each of those types is registered identically in both or missing from
    /// both, so an artifact of a board that uses only these types is as valid under one
    /// registry as under the other, whatever else differs between them.
    pub fn fingerprint_of<'a>(&self, node_types: impl IntoIterator<Item = &'a str>) -> [u8; 32] {
        let node_types: std::collections::BTreeSet<&str> = node_types.into_iter().collect();
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"flow-like/node-types");
        for name in node_types {
            hasher.update(name.as_bytes());
            hasher.update(&[0]);
            match self.registry.get(name) {
                Some((node, _)) => {
                    hasher.update(&[1]);
                    hasher.update(&node.version.unwrap_or(u32::MAX).to_le_bytes());
                    hasher.update(&node.semantic_hash().to_le_bytes());
                    hasher.update(&[node.only_offline as u8]);
                }
                None => {
                    hasher.update(&[0]);
                }
            }
        }
        *hasher.finalize().as_bytes()
    }
}

#[cfg(feature = "flow-metadata")]
pub struct FlowNodeRegistry {
    pub node_registry: Arc<FlowNodeRegistryInner>,
    pub parent: Option<Weak<FlowLikeState>>,
}

#[cfg(feature = "flow-metadata")]
impl Default for FlowNodeRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "flow-metadata")]
impl FlowNodeRegistry {
    pub fn new() -> Self {
        FlowNodeRegistry {
            node_registry: Arc::new(FlowNodeRegistryInner::new(0)),
            parent: None,
        }
    }

    pub fn initialize(&mut self, parent: Weak<FlowLikeState>) {
        self.parent = Some(parent);
    }

    pub fn get_nodes(&self) -> flow_like_types::Result<Vec<Node>> {
        let nodes = self.node_registry.get_nodes();
        Ok(nodes)
    }

    pub fn push_node(&mut self, logic: Arc<dyn NodeLogic>) {
        let mut registry =
            FlowNodeRegistryInner::from_registry(self.node_registry.registry.clone());
        let node = logic.get_node();
        registry.insert(node, logic);
        self.node_registry = Arc::new(registry);
    }

    pub fn push_nodes(&mut self, nodes: Vec<Arc<dyn NodeLogic>>) {
        let mut registry =
            FlowNodeRegistryInner::from_registry(self.node_registry.registry.clone());

        for logic in nodes {
            let node = logic.get_node();
            registry.insert(node, logic);
        }
        self.node_registry = Arc::new(registry);
    }

    pub fn get_node(&self, node_id: &str) -> flow_like_types::Result<Node> {
        let node = self.node_registry.get_node(node_id)?;
        Ok(node)
    }

    pub fn instantiate(&self, node: &Node) -> flow_like_types::Result<Arc<dyn NodeLogic>> {
        let node = self.node_registry.instantiate(node)?;
        Ok(node)
    }
}

#[cfg(feature = "flow-runtime")]
use std::sync::atomic::AtomicU64;

#[cfg(feature = "flow-runtime")]
#[derive(Clone)]
pub struct RunData {
    pub start_time: Instant,
    pub app_id: Option<Arc<str>>,
    pub board_id: Arc<str>,
    pub node_id: Arc<str>,
    pub event_id: Option<Arc<str>>,
    pub cancellation_token: CancellationToken,
    pub board_name: Option<Arc<str>>,
    pub event_name: Option<Arc<str>>,
    pub event_type: Option<Arc<str>>,
    /// Timestamp (ms since epoch) of the last node update event
    last_node_update_ms: Arc<AtomicU64>,
}

#[cfg(feature = "flow-runtime")]
impl RunData {
    pub fn new(
        board_id: &str,
        node_id: &str,
        event_id: Option<String>,
        cancellation_token: CancellationToken,
    ) -> Self {
        RunData {
            start_time: Instant::now(),
            app_id: None,
            board_id: Arc::from(board_id),
            node_id: Arc::from(node_id),
            event_id: event_id.map(|s| Arc::from(s.as_str())),
            cancellation_token,
            board_name: None,
            event_name: None,
            event_type: None,
            last_node_update_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_metadata(
        app_id: Option<String>,
        board_id: &str,
        node_id: &str,
        event_id: Option<String>,
        cancellation_token: CancellationToken,
        board_name: Option<String>,
        event_name: Option<String>,
        event_type: Option<String>,
    ) -> Self {
        RunData {
            start_time: Instant::now(),
            app_id: app_id.map(|s| Arc::from(s.as_str())),
            board_id: Arc::from(board_id),
            node_id: Arc::from(node_id),
            event_id: event_id.map(|s| Arc::from(s.as_str())),
            cancellation_token,
            board_name: board_name.map(|s| Arc::from(s.as_str())),
            event_name: event_name.map(|s| Arc::from(s.as_str())),
            event_type: event_type.map(|s| Arc::from(s.as_str())),
            last_node_update_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancellation_token.is_cancelled()
    }

    pub fn cancel(&self) {
        self.cancellation_token.cancel();
    }

    pub fn elapsed(&self) -> std::time::Duration {
        self.start_time.elapsed()
    }

    /// Update the last node update timestamp to now
    pub fn touch_last_node_update(&self) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.last_node_update_ms
            .store(now, std::sync::atomic::Ordering::Relaxed);
    }

    /// Get the last node update timestamp in milliseconds since epoch
    pub fn get_last_node_update_ms(&self) -> u64 {
        self.last_node_update_ms
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn from_event(event: &Event, cancellation_token: CancellationToken) -> Self {
        RunData {
            start_time: Instant::now(),
            app_id: None,
            board_id: Arc::from(event.board_id.as_str()),
            node_id: Arc::from(event.node_id.as_str()),
            event_id: Some(Arc::from(event.id.as_str())),
            cancellation_token,
            board_name: None,
            event_name: Some(Arc::from(event.name.as_str())),
            event_type: Some(Arc::from(event.event_type.as_str())),
            last_node_update_ms: Arc::new(AtomicU64::new(0)),
        }
    }
}

#[cfg(feature = "flow-runtime")]
const RETAINED_LANCE_INDEX_CACHE_BYTES: usize =
    if cfg!(any(target_os = "ios", target_os = "android")) {
        256 * 1024 * 1024
    } else {
        1024 * 1024 * 1024
    };
#[cfg(feature = "flow-runtime")]
const RETAINED_LANCE_METADATA_CACHE_BYTES: usize =
    if cfg!(any(target_os = "ios", target_os = "android")) {
        64 * 1024 * 1024
    } else {
        256 * 1024 * 1024
    };

/// Index and metadata cache bytes for a Lance session. Where the process has a
/// memory budget (`FLOW_LIKE_MEMORY_LIMIT_MB` from a sandbox, or Lambda's
/// configured memory) the caches take an eighth and a sixteenth of it;
/// elsewhere the retained caps apply.
#[cfg(feature = "flow-runtime")]
fn lance_cache_capacity() -> (usize, usize) {
    let budget = [
        "FLOW_LIKE_MEMORY_LIMIT_MB",
        "AWS_LAMBDA_FUNCTION_MEMORY_SIZE",
    ]
    .iter()
    .find_map(|name| std::env::var(name).ok()?.trim().parse::<usize>().ok())
    .map(|mib| mib.saturating_mul(1024 * 1024));
    lance_cache_capacity_for(budget)
}

#[cfg(feature = "flow-runtime")]
fn lance_cache_capacity_for(process_memory: Option<usize>) -> (usize, usize) {
    match process_memory {
        Some(memory) => (
            (memory / 8).min(RETAINED_LANCE_INDEX_CACHE_BYTES),
            (memory / 16).min(RETAINED_LANCE_METADATA_CACHE_BYTES),
        ),
        None => (
            RETAINED_LANCE_INDEX_CACHE_BYTES,
            RETAINED_LANCE_METADATA_CACHE_BYTES,
        ),
    }
}

// TODO: implement dashmap
#[derive(Clone)]
pub struct FlowLikeState {
    pub config: Arc<RwLock<FlowLikeConfig>>,
    pub http_client: Arc<HTTPClient>,
    /// Shared authority resolves a fresh resource lease for each cloud request.
    /// Persistent contexts retain this provider instead of a startup token.
    pub request_authorizer: Option<Arc<dyn flow_like_types::authorization::RequestAuthorizer>>,
    pub service_tls_provider: Option<Arc<dyn crate::flow::execution::service::ServiceTlsProvider>>,
    /// Shared with every execution run derived from this state: its caches
    /// outlive the run and its store registry scopes which databases runs open.
    #[cfg(feature = "flow-runtime")]
    pub lance_session: Arc<LanceSession>,

    #[cfg(feature = "bit")]
    pub download_manager: Arc<Mutex<DownloadManager>>,

    #[cfg(feature = "model")]
    pub model_provider_config: Arc<ModelProviderConfiguration>,

    #[cfg(feature = "model")]
    pub model_factory: Arc<ModelFactory>,
    #[cfg(feature = "model")]
    pub embedding_factory: Arc<EmbeddingFactory>,

    /// Reaches models hosted on other devices; only the desktop provides one.
    #[cfg(feature = "model")]
    pub device_model_connector: Option<Arc<dyn DeviceModelConnector>>,
    /// On a device, serves Local, MLX and its own device Bits from its model host.
    #[cfg(feature = "model")]
    pub local_model_router: Option<Arc<dyn LocalModelRouter>>,
    /// Where Local and MLX Bits find llama-server and the MLX helper; next to the executable
    /// unless the host installs runtime packs elsewhere.
    #[cfg(feature = "model")]
    pub runtime_locator: Arc<RuntimeLocator>,

    /// Run-scoped credential for hosted model calls. A trusted server executor
    /// sets this for a public frontend so model billing can use the app's
    /// authority while the flow retains the visitor's own integration token.
    #[cfg(feature = "model")]
    pub hosted_model_token: Option<String>,

    /// Where a run calls the private Bits of its dispatched profile, which carry no key. Only
    /// server executors set it, from a verified run token that names the Bits' owner.
    #[cfg(feature = "model")]
    pub custom_bit_relay: Option<Arc<CustomBitRelay>>,
    /// Where clients built from a private Bit's own endpoint may connect. A host that calls
    /// those endpoints for its users (the API) confines them, a server executor keeps them off
    /// its own network plane, and desktops stay open.
    #[cfg(feature = "model")]
    pub model_egress: ProviderEgress,

    #[cfg(feature = "flow-metadata")]
    pub node_registry: Arc<RwLock<FlowNodeRegistry>>,
    #[cfg(feature = "flow-metadata")]
    pub board_registry: Arc<DashMap<String, Arc<BoardCell>>>,
    #[cfg(feature = "flow-runtime")]
    pub board_run_registry: Arc<DashMap<String, Arc<RunData>>>,

    // A2UI registries for open widgets/pages
    #[cfg(feature = "flow-runtime")]
    pub widget_registry: Arc<DashMap<String, crate::a2ui::widget::Widget>>,
    #[cfg(feature = "flow-runtime")]
    pub page_registry: Arc<DashMap<String, crate::a2ui::widget::Page>>,

    /// Host-registered source resolving micro widgets from the manifests of
    /// packages added to an app (see `a2ui::micro_widget::WidgetProvider`).
    pub package_widget_source:
        Arc<RwLock<Option<Arc<dyn crate::a2ui::micro_widget::PackageWidgetSource>>>>,

    /// Host-registered source of an app's declarative widgets (see
    /// `a2ui::micro_widget::load_app_widgets`). Server executors register a
    /// hub-API client here so runs never read widgets from the meta store.
    pub app_widget_source: Arc<RwLock<Option<Arc<dyn crate::a2ui::micro_widget::AppWidgetSource>>>>,

    /// Where this state's process runs. Server-side entry points set
    /// [`ExecutionEnvironment::Server`] so process-level services without a
    /// run context (the model factory) can refuse ambient host credentials.
    #[cfg(feature = "flow-metadata")]
    pub execution_environment: ExecutionEnvironment,
}

/// Local completion runtimes available to the current host.
///
/// The llama-server runtime cannot run on mobile targets. MLX has its own
/// Apple-silicon platform constraint, so a local Bit store and the `local-ml`
/// feature do not by themselves make every local completion Bit executable.
/// Both also need their executable where the host's runtime locator points,
/// except MLX on iOS, which runs in-process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompletionModelCapabilities {
    pub local_server: bool,
    pub mlx: bool,
    /// Local CLI execution and the current desktop user's credentials.
    pub local_credentials: bool,
    /// Models hosted on other devices, reachable through a device model connector.
    pub device_models: bool,
}

impl FlowLikeState {
    pub fn new(config: FlowLikeConfig, client: HTTPClient) -> Self {
        FlowLikeState {
            config: Arc::new(RwLock::new(config)),
            http_client: Arc::new(client),
            request_authorizer: None,
            service_tls_provider: None,
            #[cfg(feature = "flow-runtime")]
            lance_session: Self::retained_lance_session(None),
            #[cfg(feature = "flow-metadata")]
            execution_environment: ExecutionEnvironment::default(),

            #[cfg(feature = "bit")]
            download_manager: Arc::new(Mutex::new(DownloadManager::new())),

            #[cfg(feature = "model")]
            model_provider_config: Arc::new(ModelProviderConfiguration::default()),
            #[cfg(feature = "model")]
            model_factory: Arc::new(ModelFactory::new()),

            #[cfg(feature = "model")]
            embedding_factory: Arc::new(EmbeddingFactory::new()),
            #[cfg(feature = "model")]
            device_model_connector: None,
            #[cfg(feature = "model")]
            local_model_router: None,
            #[cfg(feature = "model")]
            runtime_locator: Arc::new(RuntimeLocator::beside_current_exe()),

            #[cfg(feature = "model")]
            hosted_model_token: None,
            #[cfg(feature = "model")]
            custom_bit_relay: None,
            #[cfg(feature = "model")]
            model_egress: ProviderEgress::Open,

            #[cfg(feature = "flow-metadata")]
            node_registry: Arc::new(RwLock::new(FlowNodeRegistry::new())),
            #[cfg(feature = "flow-metadata")]
            board_registry: Arc::new(DashMap::new()),
            #[cfg(feature = "flow-runtime")]
            board_run_registry: Arc::new(DashMap::new()),

            #[cfg(feature = "flow-runtime")]
            widget_registry: Arc::new(DashMap::new()),
            #[cfg(feature = "flow-runtime")]
            page_registry: Arc::new(DashMap::new()),

            package_widget_source: Arc::new(RwLock::new(None)),
            app_widget_source: Arc::new(RwLock::new(None)),
        }
    }

    #[cfg(feature = "model")]
    pub fn new_with_model_config(
        config: FlowLikeConfig,
        client: HTTPClient,
        model_provider_config: ModelProviderConfiguration,
    ) -> Self {
        FlowLikeState {
            config: Arc::new(RwLock::new(config)),
            http_client: Arc::new(client),
            request_authorizer: None,
            service_tls_provider: None,
            #[cfg(feature = "flow-runtime")]
            lance_session: Self::retained_lance_session(None),
            #[cfg(feature = "flow-metadata")]
            execution_environment: ExecutionEnvironment::default(),

            #[cfg(feature = "bit")]
            download_manager: Arc::new(Mutex::new(DownloadManager::new())),

            model_provider_config: Arc::new(model_provider_config),
            model_factory: Arc::new(ModelFactory::new()),
            embedding_factory: Arc::new(EmbeddingFactory::new()),
            device_model_connector: None,
            local_model_router: None,
            runtime_locator: Arc::new(RuntimeLocator::beside_current_exe()),
            hosted_model_token: None,
            custom_bit_relay: None,
            model_egress: ProviderEgress::Open,

            #[cfg(feature = "flow-metadata")]
            node_registry: Arc::new(RwLock::new(FlowNodeRegistry::new())),
            #[cfg(feature = "flow-metadata")]
            board_registry: Arc::new(DashMap::new()),
            #[cfg(feature = "flow-runtime")]
            board_run_registry: Arc::new(DashMap::new()),

            #[cfg(feature = "flow-runtime")]
            widget_registry: Arc::new(DashMap::new()),
            #[cfg(feature = "flow-runtime")]
            page_registry: Arc::new(DashMap::new()),

            package_widget_source: Arc::new(RwLock::new(None)),
            app_widget_source: Arc::new(RwLock::new(None)),
        }
    }

    /// Register the host implementation resolving package widgets for apps.
    pub async fn register_package_widget_source(
        &self,
        source: Arc<dyn crate::a2ui::micro_widget::PackageWidgetSource>,
    ) {
        let mut guard = self.package_widget_source.write().await;
        *guard = Some(source);
    }

    pub async fn package_widget_source(
        &self,
    ) -> Option<Arc<dyn crate::a2ui::micro_widget::PackageWidgetSource>> {
        self.package_widget_source.read().await.clone()
    }

    /// Register the host implementation supplying an app's declarative widgets.
    pub async fn register_app_widget_source(
        &self,
        source: Arc<dyn crate::a2ui::micro_widget::AppWidgetSource>,
    ) {
        let mut guard = self.app_widget_source.write().await;
        *guard = Some(source);
    }

    pub async fn app_widget_source(
        &self,
    ) -> Option<Arc<dyn crate::a2ui::micro_widget::AppWidgetSource>> {
        self.app_widget_source.read().await.clone()
    }

    #[cfg(feature = "bit")]
    pub fn download_manager(&self) -> Arc<Mutex<DownloadManager>> {
        self.download_manager.clone()
    }

    #[cfg(feature = "model")]
    pub fn model_factory(&self) -> Arc<ModelFactory> {
        self.model_factory.clone()
    }

    /// Lets model selection try device Bits and, on a device, the Bits its model host serves;
    /// `None` where neither a connector nor a router exists.
    #[cfg(feature = "model")]
    pub fn device_model_probe(&self, interaction: Interaction) -> Option<DeviceModelProbe> {
        DeviceModelProbe::for_host(
            self.device_model_connector.clone(),
            self.local_model_router.clone(),
            interaction,
        )
    }

    #[cfg(feature = "flow-runtime")]
    pub fn with_lance_session(&self, builder: ConnectBuilder) -> ConnectBuilder {
        builder.session(self.lance_session.clone())
    }

    #[cfg(feature = "flow-runtime")]
    pub fn set_lance_store_registry(
        &mut self,
        registry: Arc<flow_like_storage::lance_io::object_store::ObjectStoreRegistry>,
    ) {
        self.lance_session = Self::retained_lance_session(Some(registry));
    }

    /// A session sized for a process that keeps it across runs or requests.
    /// Lance's defaults (6 GiB index, 1 GiB metadata) exceed the memory of most
    /// hosts, so the caches would grow until the process is killed instead of
    /// evicting. On Android, local tables are served by stores that never hard link.
    #[cfg(feature = "flow-runtime")]
    pub fn retained_lance_session(
        registry: Option<Arc<flow_like_storage::lance_io::object_store::ObjectStoreRegistry>>,
    ) -> Arc<LanceSession> {
        let (index_cache_bytes, metadata_cache_bytes) = lance_cache_capacity();
        let registry = registry.unwrap_or_default();
        if cfg!(target_os = "android") {
            flow_like_storage::android_store::serve_local_without_hard_links(&registry);
        }
        Arc::new(LanceSession::new(
            index_cache_bytes,
            metadata_cache_bytes,
            registry,
        ))
    }

    /// Persist a trigger that never became a run, so it still shows up in the
    /// board's run history with the reason attached.
    #[cfg(feature = "flow-runtime")]
    pub async fn record_rejected_run(
        &self,
        rejection: &crate::flow::execution::rejection::RejectedRun,
    ) -> flow_like_types::Result<LogMeta> {
        use flow_like_types::anyhow;

        let (db_fn, write_options, log_store, run_index) = {
            let guard = self.config.read().await;
            (
                guard.callbacks.build_logs_database.clone(),
                guard.callbacks.lance_write_options.clone(),
                guard.stores.log_store.clone(),
                guard.callbacks.run_index.clone(),
            )
        };

        let db_fn = db_fn.ok_or_else(|| anyhow!("No log database configured"))?;
        let base_path = rejection.base_path()?;
        let db = self
            .with_lance_session(db_fn(base_path.clone()))
            .execute()
            .await
            .map_err(|e| anyhow!("Failed to open log database: {}, {:?}", base_path, e))?;

        rejection
            .write(
                db,
                write_options.as_ref(),
                log_store.as_ref(),
                run_index.as_ref(),
            )
            .await
    }

    pub fn for_execution_run(&self) -> Self {
        FlowLikeState {
            config: self.config.clone(),
            http_client: self.http_client.clone(),
            request_authorizer: self.request_authorizer.clone(),
            service_tls_provider: self.service_tls_provider.clone(),
            #[cfg(feature = "flow-runtime")]
            lance_session: self.lance_session.clone(),
            #[cfg(feature = "flow-metadata")]
            execution_environment: self.execution_environment,

            #[cfg(feature = "bit")]
            download_manager: self.download_manager.clone(),

            #[cfg(feature = "model")]
            model_provider_config: self.model_provider_config.clone(),
            #[cfg(feature = "model")]
            model_factory: self.model_factory.clone(),
            #[cfg(feature = "model")]
            embedding_factory: self.embedding_factory.clone(),
            #[cfg(feature = "model")]
            device_model_connector: self.device_model_connector.clone(),
            #[cfg(feature = "model")]
            local_model_router: self.local_model_router.clone(),
            #[cfg(feature = "model")]
            runtime_locator: self.runtime_locator.clone(),
            #[cfg(feature = "model")]
            hosted_model_token: self.hosted_model_token.clone(),
            #[cfg(feature = "model")]
            custom_bit_relay: self.custom_bit_relay.clone(),
            #[cfg(feature = "model")]
            model_egress: self.model_egress,

            #[cfg(feature = "flow-metadata")]
            node_registry: self.node_registry.clone(),
            #[cfg(feature = "flow-metadata")]
            board_registry: Arc::new(DashMap::new()),
            #[cfg(feature = "flow-runtime")]
            board_run_registry: Arc::new(DashMap::new()),

            #[cfg(feature = "flow-runtime")]
            widget_registry: Arc::new(DashMap::new()),
            #[cfg(feature = "flow-runtime")]
            page_registry: Arc::new(DashMap::new()),

            package_widget_source: self.package_widget_source.clone(),
            app_widget_source: self.app_widget_source.clone(),
        }
    }

    #[cfg(feature = "flow-metadata")]
    pub fn node_registry(&self) -> Arc<RwLock<FlowNodeRegistry>> {
        self.node_registry.clone()
    }

    #[cfg(feature = "flow-metadata")]
    pub fn board_registry(&self) -> Arc<DashMap<String, Arc<BoardCell>>> {
        self.board_registry.clone()
    }

    #[cfg(feature = "flow-metadata")]
    pub fn get_board(
        &self,
        board_id: &str,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<Arc<BoardCell>> {
        let key = if let Some(version) = version {
            format!("{}-{}-{}-{}", board_id, version.0, version.1, version.2)
        } else {
            board_id.to_string()
        };

        let board = self.board_registry.try_get(&key);

        match board.try_unwrap() {
            Some(board) => Ok(board.clone()),
            None => Err(flow_like_types::anyhow!(
                "Board not found or could not be locked"
            )),
        }
    }

    #[cfg(feature = "flow-metadata")]
    pub fn get_template(
        &self,
        template_id: &str,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<Arc<BoardCell>> {
        let key = if let Some(version) = version {
            format!("{}-{}-{}-{}", template_id, version.0, version.1, version.2)
        } else {
            template_id.to_string()
        };

        let board = self.board_registry.try_get(&key);

        match board.try_unwrap() {
            Some(board) => Ok(board.clone()),
            None => Err(flow_like_types::anyhow!(
                "Board not found or could not be locked"
            )),
        }
    }

    #[cfg(feature = "flow-metadata")]
    pub fn remove_board(&self, board_id: &str) -> flow_like_types::Result<Option<Arc<BoardCell>>> {
        let removed = self.board_registry.remove(board_id);

        match removed {
            Some((_id, board)) => Ok(Some(board)),
            None => Ok(None),
        }
    }

    #[cfg(feature = "flow-metadata")]
    pub fn register_board(
        &self,
        board_id: &str,
        board: Arc<BoardCell>,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<()> {
        let key = if let Some(version) = version {
            format!("{}-{}-{}-{}", board_id, version.0, version.1, version.2)
        } else {
            board_id.to_string()
        };
        self.board_registry.insert(key, board.clone());
        Ok(())
    }

    #[cfg(feature = "flow-runtime")]
    pub fn board_run_registry(&self) -> Arc<DashMap<String, Arc<RunData>>> {
        self.board_run_registry.clone()
    }

    #[cfg(feature = "flow-runtime")]
    pub fn list_runs(&self) -> flow_like_types::Result<Vec<(String, Arc<RunData>)>> {
        let runs = self
            .board_run_registry
            .iter()
            .map(|entry| (entry.key().clone(), entry.value().clone()))
            .collect::<Vec<_>>();
        Ok(runs)
    }

    #[cfg(feature = "flow-runtime")]
    pub fn register_run(&self, run_id: &str, run: RunData) {
        self.board_run_registry
            .insert(run_id.to_string(), Arc::new(run));
    }

    #[cfg(feature = "flow-runtime")]
    pub fn remove_and_cancel_run(&self, run_id: &str) -> flow_like_types::Result<()> {
        let removed = self.board_run_registry.remove(run_id);
        if let Some((_id, run)) = removed
            && !run.is_cancelled()
        {
            run.cancel();
        }

        Ok(())
    }

    #[cfg(feature = "flow-runtime")]
    pub fn get_run(&self, run_id: &str) -> flow_like_types::Result<Arc<RunData>> {
        let run = self.board_run_registry.try_get(run_id);

        match run.try_unwrap() {
            Some(run) => Ok(run.clone()),
            None => Err(flow_like_types::anyhow!(
                "Run not found or could not be locked"
            )),
        }
    }

    #[cfg(feature = "flow-runtime")]
    pub async fn query_run(
        &self,
        meta: &LogMeta,
        query: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> flow_like_types::Result<Vec<LogMessage>> {
        use flow_like_storage::{
            lancedb::query::{ExecutableQuery, QueryBase},
            serde_arrow,
        };
        use futures::TryStreamExt;

        use crate::flow::execution::log::StoredLogMessage;

        let limit = limit.unwrap_or(100);
        let offset = offset.unwrap_or(0);

        let db = match self.open_run_log_table_direct(meta).await? {
            std::result::Result::Ok(table) => table,
            // A run that logged nothing has no table. One whose count says it
            // logged keeps the not-found error: its logs are gone.
            std::result::Result::Err(missing)
                if meta.logs.unwrap_or(0) == 0 || meta.logs_not_kept.unwrap_or(0) > 0 =>
            {
                tracing::debug!(run_id = %meta.run_id, error = %missing, "Run has no log table");
                return Ok(Vec::new());
            }
            std::result::Result::Err(missing) => {
                return Err(flow_like_types::Error::new(missing).context(format!(
                    "Run {} logged {} messages but its log table is missing",
                    meta.run_id,
                    meta.logs.unwrap_or_default()
                )));
            }
        };
        let mut q = db.query();

        if !query.is_empty() {
            q = q.only_if(query);
        }

        let results = q.offset(offset).limit(limit).execute().await?;
        let results = results.try_collect::<Vec<_>>().await?;

        let mut log_messages = Vec::with_capacity(results.len() * 10);
        for result in results {
            let result = serde_arrow::from_record_batch::<Vec<StoredLogMessage>>(&result)
                .unwrap_or_default();
            let result = result
                .into_iter()
                .map(|log| {
                    let log: LogMessage = log.into();
                    log
                })
                .collect::<Vec<_>>();
            log_messages.extend(result);
        }

        Ok(log_messages)
    }

    /// The run's log table, or `None` when the run never flushed a log.
    #[cfg(feature = "flow-runtime")]
    async fn open_run_log_table(
        &self,
        meta: &LogMeta,
    ) -> flow_like_types::Result<Option<flow_like_storage::lancedb::Table>> {
        Ok(self.open_run_log_table_direct(meta).await?.ok())
    }

    /// Opens the run's table by name, without listing the board's other runs.
    /// The inner `Err` is LanceDB's not-found error for a run without a table.
    #[cfg(feature = "flow-runtime")]
    async fn open_run_log_table_direct(
        &self,
        meta: &LogMeta,
    ) -> flow_like_types::Result<
        Result<flow_like_storage::lancedb::Table, flow_like_storage::lancedb::Error>,
    > {
        use flow_like_storage::lancedb;
        use flow_like_types::anyhow;

        let db_fn = {
            let guard = self.config.read().await;
            guard.callbacks.build_logs_database.clone()
        }
        .ok_or_else(|| anyhow!("No log database configured"))?;
        let base_path =
            crate::flow::execution::run_index::runs_base_path(&meta.app_id, &meta.board_id);
        let db = db_fn(base_path).execute().await?;
        // LanceDB unwraps name validation when it derives the table URI.
        lancedb::utils::validate_table_name(&meta.run_id)?;
        match db.open_table(&meta.run_id).execute().await {
            std::result::Result::Ok(table) => Ok(std::result::Result::Ok(table)),
            std::result::Result::Err(missing @ lancedb::Error::TableNotFound { .. }) => {
                Ok(std::result::Result::Err(missing))
            }
            std::result::Result::Err(error) => Err(error.into()),
        }
    }

    #[cfg(feature = "flow-runtime")]
    pub async fn query_run_logs(
        &self,
        meta: &LogMeta,
        query: &crate::flow::execution::log_query::LogQuery,
        offset: usize,
        limit: usize,
    ) -> flow_like_types::Result<Vec<LogMessage>> {
        match self.open_run_log_table(meta).await? {
            Some(table) => {
                crate::flow::execution::log_query::query_log_page(&table, query, offset, limit)
                    .await
            }
            None => Ok(Vec::new()),
        }
    }

    #[cfg(feature = "flow-runtime")]
    pub async fn count_run_logs(
        &self,
        meta: &LogMeta,
        query: &crate::flow::execution::log_query::LogQuery,
    ) -> flow_like_types::Result<usize> {
        match self.open_run_log_table(meta).await? {
            Some(table) => crate::flow::execution::log_query::count_logs(&table, query).await,
            None => Ok(0),
        }
    }

    /// The summary recorded with the run, else one computed from its log table.
    #[cfg(feature = "flow-runtime")]
    pub async fn run_log_summary(
        &self,
        meta: &LogMeta,
    ) -> flow_like_types::Result<Option<crate::flow::execution::log_summary::LogSummary>> {
        let log_store = self.config.read().await.stores.log_store.clone();
        if let Some(store) = &log_store
            && let Some(summary) = crate::flow::execution::log_summary::read_run_summary(
                store,
                &meta.app_id,
                &meta.board_id,
                &meta.run_id,
            )
            .await?
        {
            return Ok(Some(summary));
        }
        let Some(table) = self.open_run_log_table(meta).await? else {
            return Ok(None);
        };
        let visited = meta
            .nodes
            .as_ref()
            .map(|nodes| nodes.iter().map(|(id, _)| id.clone()).collect());
        Ok(Some(
            crate::flow::execution::log_query::scan_log_summary(&table, visited).await?,
        ))
    }

    #[inline]
    pub async fn stores(state: &Arc<FlowLikeState>) -> FlowLikeStores {
        state.config.read().await.stores.clone()
    }

    #[inline]
    pub async fn project_storage_store(
        state: &Arc<FlowLikeState>,
    ) -> flow_like_types::Result<FlowLikeStore> {
        state
            .config
            .read()
            .await
            .stores
            .app_storage_store
            .clone()
            .ok_or(flow_like_types::anyhow!("No project store"))
    }

    #[inline]
    pub async fn project_meta_store(
        state: &Arc<FlowLikeState>,
    ) -> flow_like_types::Result<FlowLikeStore> {
        state
            .config
            .read()
            .await
            .stores
            .app_meta_store
            .clone()
            .ok_or(flow_like_types::anyhow!("No project store"))
    }

    #[inline]
    pub async fn bit_store(state: &Arc<FlowLikeState>) -> flow_like_types::Result<FlowLikeStore> {
        state
            .config
            .read()
            .await
            .stores
            .bits_store
            .clone()
            .ok_or(flow_like_types::anyhow!("No bit store"))
    }

    /// Whether this host can execute models whose weights must be loaded from
    /// the local Bit store.
    ///
    /// Feature availability alone is insufficient for a server binary because
    /// Cargo can unify `local-ml` through another dependency while the runtime
    /// keeps Bits in object storage. Local model loaders require both compiled
    /// support and a filesystem-backed Bit store.
    #[inline]
    pub async fn can_execute_local_bit_models(state: &Arc<FlowLikeState>) -> bool {
        let has_local_bit_store = Self::bit_store(state)
            .await
            .is_ok_and(|store| matches!(store, FlowLikeStore::Local(_)));
        local_ml_execution_available(cfg!(feature = "local-ml"), has_local_bit_store)
    }

    /// Completion runtimes this host can execute without an API proxy.
    #[cfg(feature = "model")]
    pub async fn completion_model_capabilities(
        state: &Arc<FlowLikeState>,
    ) -> CompletionModelCapabilities {
        let installed = InstalledRuntimes {
            llama_server: state.runtime_locator.installed_llama_server().is_ok(),
            mlx_service: state.runtime_locator.installed_mlx_service().is_ok(),
        };
        let mut capabilities = Self::local_completion_runtimes(state, installed).await;
        capabilities.local_credentials = matches!(
            state.execution_environment,
            ExecutionEnvironment::Local | ExecutionEnvironment::Desktop
        ) && !cfg!(any(
            target_arch = "wasm32",
            target_os = "ios",
            target_os = "android"
        ));
        capabilities.device_models = state.device_model_connector.is_some();
        capabilities
    }

    /// The local completion runtimes this host could execute once their executables are installed.
    #[cfg(feature = "model")]
    pub(crate) async fn installable_completion_runtimes(
        state: &Arc<FlowLikeState>,
    ) -> CompletionModelCapabilities {
        let every_runtime = InstalledRuntimes {
            llama_server: true,
            mlx_service: true,
        };
        Self::local_completion_runtimes(state, every_runtime).await
    }

    #[cfg(feature = "model")]
    async fn local_completion_runtimes(
        state: &Arc<FlowLikeState>,
        installed: InstalledRuntimes,
    ) -> CompletionModelCapabilities {
        completion_model_capabilities_for_host(
            Self::can_execute_local_bit_models(state).await,
            cfg!(any(target_os = "ios", target_os = "android")),
            crate::bit::can_host_mlx(),
            installed,
        )
    }

    #[inline]
    pub async fn user_store(state: &Arc<FlowLikeState>) -> flow_like_types::Result<FlowLikeStore> {
        state
            .config
            .read()
            .await
            .stores
            .user_store
            .clone()
            .ok_or(flow_like_types::anyhow!("No user store"))
    }
}

fn local_ml_execution_available(local_ml_enabled: bool, has_local_bit_store: bool) -> bool {
    local_ml_enabled && has_local_bit_store
}

/// Which local runtime executables the host's runtime locator resolves.
#[cfg(feature = "model")]
#[derive(Clone, Copy, Default)]
struct InstalledRuntimes {
    llama_server: bool,
    mlx_service: bool,
}

#[cfg(feature = "model")]
fn completion_model_capabilities_for_host(
    local_bit_models_available: bool,
    is_mobile: bool,
    can_host_mlx: bool,
    installed: InstalledRuntimes,
) -> CompletionModelCapabilities {
    CompletionModelCapabilities {
        local_server: local_bit_models_available && !is_mobile && installed.llama_server,
        // Mobile MLX runs in-process rather than in the helper.
        mlx: local_bit_models_available && can_host_mlx && (is_mobile || installed.mlx_service),
        local_credentials: false,
        device_models: false,
    }
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum ToastLevel {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct ToastEvent {
    pub message: String,
    pub level: ToastLevel,
}

impl ToastEvent {
    pub fn new(message: &str, level: ToastLevel) -> Self {
        ToastEvent {
            message: message.to_string(),
            level,
        }
    }
}

impl Default for ToastEvent {
    fn default() -> Self {
        ToastEvent {
            message: "".to_string(),
            level: ToastLevel::Info,
        }
    }
}

/// Event sent via InterCom to show progress to the user
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ProgressEvent {
    /// Unique identifier to update/dismiss this progress toast
    pub id: String,
    /// The message shown to the user
    pub message: String,
    /// Progress value between 0 and 100 (None to dismiss)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// Whether this is the final update (dismisses or completes the progress)
    #[serde(default)]
    pub done: bool,
    /// Whether the operation succeeded (only relevant when done=true)
    #[serde(default)]
    pub success: bool,
}

impl ProgressEvent {
    pub fn new(id: &str, message: &str, progress: Option<u8>) -> Self {
        ProgressEvent {
            id: id.to_string(),
            message: message.to_string(),
            progress,
            done: false,
            success: false,
        }
    }

    pub fn done(id: &str, message: &str, success: bool) -> Self {
        ProgressEvent {
            id: id.to_string(),
            message: message.to_string(),
            progress: if success { Some(100) } else { None },
            done: true,
            success,
        }
    }
}

/// Event sent via InterCom to notify the user
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct NotificationEvent {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    pub show_desktop: bool,

    /// Event ID that triggered this workflow execution.
    /// If present, UIs can persist the notification via the backend API.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,

    /// Target user sub (for project-user notifications)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_user_sub: Option<String>,

    /// Optional tracking info
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_node_id: Option<String>,
}

impl NotificationEvent {
    pub fn new(title: &str) -> Self {
        NotificationEvent {
            title: title.to_string(),
            description: None,
            icon: None,
            link: None,
            show_desktop: true,
            event_id: None,
            target_user_sub: None,
            source_run_id: None,
            source_node_id: None,
        }
    }

    pub fn with_description(mut self, description: &str) -> Self {
        self.description = Some(description.to_string());
        self
    }

    pub fn with_icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.to_string());
        self
    }

    pub fn with_link(mut self, link: &str) -> Self {
        self.link = Some(link.to_string());
        self
    }

    pub fn with_event_id(mut self, event_id: &str) -> Self {
        if !event_id.trim().is_empty() {
            self.event_id = Some(event_id.to_string());
        }
        self
    }

    pub fn with_target_user_sub(mut self, target_user_sub: &str) -> Self {
        if !target_user_sub.trim().is_empty() {
            self.target_user_sub = Some(target_user_sub.to_string());
        }
        self
    }

    pub fn with_source_run_id(mut self, run_id: &str) -> Self {
        if !run_id.trim().is_empty() {
            self.source_run_id = Some(run_id.to_string());
        }
        self
    }

    pub fn with_source_node_id(mut self, node_id: &str) -> Self {
        if !node_id.trim().is_empty() {
            self.source_node_id = Some(node_id.to_string());
        }
        self
    }

    pub fn with_desktop(mut self, show_desktop: bool) -> Self {
        self.show_desktop = show_desktop;
        self
    }
}

impl Default for NotificationEvent {
    fn default() -> Self {
        NotificationEvent {
            title: String::new(),
            description: None,
            icon: None,
            link: None,
            show_desktop: true,
            event_id: None,
            target_user_sub: None,
            source_run_id: None,
            source_node_id: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use flow_like_storage::object_store::{ObjectStoreExt, PutPayload};
    use flow_like_types::{Bytes, Cacheable, tokio};

    use super::*;
    use std::path::PathBuf;

    #[test]
    fn execution_states_share_live_authority() {
        use flow_like_types::authorization::{
            AuthorizationError, AuthorizationRequest, RequestAuthorization, RequestAuthorizer,
        };
        struct Denied;
        impl RequestAuthorizer for Denied {
            fn authorize<'a>(
                &'a self,
                _: AuthorizationRequest<'a>,
            ) -> std::pin::Pin<
                Box<
                    dyn Future<Output = Result<RequestAuthorization, AuthorizationError>>
                        + Send
                        + 'a,
                >,
            > {
                Box::pin(async { Err(AuthorizationError::Denied) })
            }
        }
        let provider: Arc<dyn RequestAuthorizer> = Arc::new(Denied);
        let mut state = FlowLikeState::new(
            FlowLikeConfig::with_default_store(FlowLikeStore::Memory(Arc::new(
                flow_like_storage::object_store::memory::InMemory::new(),
            ))),
            HTTPClient::new_without_refetch(),
        );
        state.request_authorizer = Some(provider.clone());
        let run_state = state.for_execution_run();
        assert!(Arc::ptr_eq(
            run_state.request_authorizer.as_ref().unwrap(),
            &provider
        ));
    }

    #[test]
    #[cfg(feature = "flow-runtime")]
    fn execution_runs_share_the_lance_session_and_its_scoped_registry() {
        let mut state = FlowLikeState::new(
            FlowLikeConfig::with_default_store(FlowLikeStore::Memory(Arc::new(
                flow_like_storage::object_store::memory::InMemory::new(),
            ))),
            HTTPClient::new_without_refetch(),
        );
        let registry =
            Arc::new(flow_like_storage::lance_io::object_store::ObjectStoreRegistry::empty());
        state.set_lance_store_registry(registry.clone());
        let first = state.for_execution_run();
        let second = state.for_execution_run();
        assert!(Arc::ptr_eq(&state.lance_session, &first.lance_session));
        assert!(Arc::ptr_eq(&first.lance_session, &second.lance_session));
        assert!(Arc::ptr_eq(
            &registry,
            &first.lance_session.store_registry()
        ));

        let retained = FlowLikeState::retained_lance_session(Some(registry.clone()));
        assert!(Arc::ptr_eq(&registry, &retained.store_registry()));
    }

    #[test]
    #[cfg(feature = "flow-runtime")]
    fn lance_caches_follow_lambda_memory_and_never_exceed_the_retained_caps() {
        const MIB: usize = 1024 * 1024;
        assert_eq!(
            super::lance_cache_capacity_for(Some(1280 * MIB)),
            (160 * MIB, 80 * MIB)
        );
        assert_eq!(
            super::lance_cache_capacity_for(Some(2048 * MIB)),
            (256 * MIB, 128 * MIB)
        );
        let retained = (
            super::RETAINED_LANCE_INDEX_CACHE_BYTES,
            super::RETAINED_LANCE_METADATA_CACHE_BYTES,
        );
        assert_eq!(super::lance_cache_capacity_for(Some(10240 * MIB)), retained);
        assert_eq!(super::lance_cache_capacity_for(None), retained);
    }

    #[test]
    fn object_store_path_serialization() {
        let path = Path::from("test").join("path").join("one");
        let event = PathBuf::from("random").join(path.to_string());
        assert_eq!(path.to_string(), "test/path/one".to_string());
        assert_eq!(event.to_str().unwrap(), "random/test/path/one");
    }

    #[tokio::test]
    async fn test_object_store_any_cast() {
        let memory_store = flow_like_storage::object_store::memory::InMemory::new();
        let test_string = b"Hi, I am Testing";
        let test_path = Path::from("test");
        memory_store
            .put(&test_path, PutPayload::from_static(test_string))
            .await
            .unwrap();
        let store: FlowLikeStore = FlowLikeStore::Other(Arc::new(memory_store));
        let store: Arc<dyn Cacheable> = Arc::new(store.clone());
        let down_casted: &FlowLikeStore = store.downcast_ref().unwrap();
        let read_bytes: Bytes = down_casted
            .as_generic()
            .get(&test_path)
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let test_bytes = Bytes::from_static(test_string);
        assert_eq!(read_bytes, test_bytes);
    }

    #[test]
    fn local_ml_execution_requires_compiled_support_and_a_local_bit_store() {
        assert!(local_ml_execution_available(true, true));
        assert!(!local_ml_execution_available(true, false));
        assert!(!local_ml_execution_available(false, true));
        assert!(!local_ml_execution_available(false, false));
    }

    const ALL_RUNTIMES: InstalledRuntimes = InstalledRuntimes {
        llama_server: true,
        mlx_service: true,
    };

    #[test]
    fn completion_capabilities_keep_mobile_and_mlx_constraints_separate() {
        assert_eq!(
            completion_model_capabilities_for_host(true, true, true, ALL_RUNTIMES),
            CompletionModelCapabilities {
                local_server: false,
                mlx: true,
                local_credentials: false,
                device_models: false,
            }
        );
        assert_eq!(
            completion_model_capabilities_for_host(true, false, false, ALL_RUNTIMES),
            CompletionModelCapabilities {
                local_server: true,
                mlx: false,
                local_credentials: false,
                device_models: false,
            }
        );
        assert_eq!(
            completion_model_capabilities_for_host(false, false, true, ALL_RUNTIMES),
            CompletionModelCapabilities::default()
        );
    }

    #[test]
    fn local_runtimes_count_only_once_their_executables_exist() {
        let none = InstalledRuntimes::default();
        assert_eq!(
            completion_model_capabilities_for_host(true, false, true, none),
            CompletionModelCapabilities::default()
        );
        assert_eq!(
            completion_model_capabilities_for_host(
                true,
                false,
                true,
                InstalledRuntimes {
                    llama_server: true,
                    mlx_service: false,
                },
            ),
            CompletionModelCapabilities {
                local_server: true,
                ..CompletionModelCapabilities::default()
            }
        );
        assert_eq!(
            completion_model_capabilities_for_host(
                true,
                false,
                true,
                InstalledRuntimes {
                    llama_server: false,
                    mlx_service: true,
                },
            ),
            CompletionModelCapabilities {
                mlx: true,
                ..CompletionModelCapabilities::default()
            }
        );
        assert!(
            completion_model_capabilities_for_host(true, true, true, none).mlx,
            "mobile MLX runs in-process and needs no helper"
        );
    }

    #[test]
    fn states_find_runtimes_next_to_the_executable_and_share_them_with_runs() {
        let mut state = FlowLikeState::new(
            FlowLikeConfig::with_default_store(FlowLikeStore::Memory(Arc::new(
                flow_like_storage::object_store::memory::InMemory::new(),
            ))),
            HTTPClient::new_without_refetch(),
        );
        assert_eq!(*state.runtime_locator, RuntimeLocator::beside_current_exe());

        let packs = Arc::new(RuntimeLocator::bundled_in(std::path::Path::new(
            "/var/lib/flow-like/runtimes",
        )));
        state.runtime_locator = packs.clone();
        assert!(Arc::ptr_eq(
            &state.for_execution_run().runtime_locator,
            &packs
        ));
    }

    #[tokio::test]
    async fn local_agent_credentials_follow_the_execution_host_without_local_ml() {
        for environment in [
            ExecutionEnvironment::Local,
            ExecutionEnvironment::Desktop,
            ExecutionEnvironment::Mobile,
            ExecutionEnvironment::Server,
            ExecutionEnvironment::BrowserSandbox,
        ] {
            let mut state = FlowLikeState::new(
                FlowLikeConfig::with_default_store(FlowLikeStore::Memory(Arc::new(
                    flow_like_storage::object_store::memory::InMemory::new(),
                ))),
                HTTPClient::new_without_refetch(),
            );
            state.execution_environment = environment;
            let capabilities = FlowLikeState::completion_model_capabilities(&Arc::new(state)).await;
            assert!(!capabilities.local_server);
            assert_eq!(
                capabilities.local_credentials,
                matches!(
                    environment,
                    ExecutionEnvironment::Local | ExecutionEnvironment::Desktop
                ) && !cfg!(any(
                    target_arch = "wasm32",
                    target_os = "ios",
                    target_os = "android"
                )),
                "{environment:?}"
            );
        }
    }

    #[tokio::test]
    async fn device_models_follow_the_connector_into_execution_runs() {
        use crate::models::device::testing::{FakeConnector, FakeRouter, endpoint};

        let mut state = FlowLikeState::new(
            FlowLikeConfig::with_default_store(FlowLikeStore::Memory(Arc::new(
                flow_like_storage::object_store::memory::InMemory::new(),
            ))),
            HTTPClient::new_without_refetch(),
        );
        let without = Arc::new(state.for_execution_run());
        assert!(
            !FlowLikeState::completion_model_capabilities(&without)
                .await
                .device_models
        );
        assert!(without.device_model_probe(Interaction::Forbidden).is_none());

        state.device_model_connector =
            Some(FakeConnector::serving(endpoint("http://127.0.0.1:9/v1")));
        state.local_model_router = Some(Arc::new(FakeRouter(endpoint("http://127.0.0.1:9/v1"))));
        let run = Arc::new(state.for_execution_run());
        assert!(
            FlowLikeState::completion_model_capabilities(&run)
                .await
                .device_models
        );
        assert!(run.local_model_router.is_some());
        assert!(run.device_model_probe(Interaction::Forbidden).is_some());
    }

    #[tokio::test]
    async fn object_backed_bit_store_disables_local_ml_execution() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));

        assert!(!FlowLikeState::can_execute_local_bit_models(&state).await);
    }
}
