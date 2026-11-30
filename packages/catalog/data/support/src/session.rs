#[cfg(feature = "execute")]
use flow_like::flow::execution::ExecutionEnvironment;
#[cfg(feature = "execute")]
use flow_like::flow::execution::context::ExecutionContext;
#[cfg(feature = "execute")]
use flow_like_catalog_core::NodeDBConnection;
#[cfg(feature = "execute")]
use flow_like_storage::datafusion::catalog::TableProvider;
#[cfg(feature = "execute")]
use flow_like_storage::datafusion::common::TableReference;
#[cfg(feature = "execute")]
use flow_like_storage::datafusion::execution::object_store::{
    DefaultObjectStoreRegistry, ObjectStoreRegistry,
};
#[cfg(feature = "execute")]
use flow_like_storage::datafusion::execution::runtime_env::{RuntimeEnv, RuntimeEnvBuilder};
#[cfg(all(feature = "execute", feature = "federation"))]
use flow_like_storage::datafusion::execution::session_state::SessionStateBuilder;
#[cfg(feature = "execute")]
use flow_like_storage::datafusion::prelude::{SessionConfig, SessionContext};
#[cfg(all(feature = "execute", feature = "federation"))]
use flow_like_storage::datafusion_federation::{FederatedQueryPlanner, default_optimizer_rules};
#[cfg(feature = "execute")]
use flow_like_storage::num_cpus;
use flow_like_types::JsonSchema;
#[cfg(feature = "execute")]
use flow_like_types::async_trait;
#[cfg(feature = "execute")]
use flow_like_types::reqwest::Url;
#[cfg(feature = "execute")]
use flow_like_types::{Cacheable, sync::Mutex};
use serde::{Deserialize, Serialize};
#[cfg(feature = "execute")]
use std::{collections::HashMap, sync::Arc};

#[derive(Default, Serialize, Deserialize, JsonSchema, Clone)]
pub struct DataFusionSession {
    pub cache_key: String,
}

/// A table registration whose expensive work — file downloads, parsing, schema
/// inference, connection setup — is postponed until a node actually queries the engine.
///
/// Mount nodes enqueue one of these via [`CachedDataFusionSession::defer_mount`] instead
/// of registering immediately; [`DataFusionSession::load`] applies the queue before any
/// consumer touches `ctx`. A cached query that never loads the session therefore never
/// pays for the mounts either.
#[cfg(feature = "execute")]
#[async_trait]
pub trait DeferredMount: Send + Sync {
    /// Short human-readable description used in logs and error messages, e.g.
    /// "Excel workbook 'sales.xlsx'".
    fn describe(&self) -> String;

    /// Identity used to collapse repeats: deferring a mount evicts any queued mount
    /// with the same key (a mount node re-run in a loop replaces its earlier self
    /// instead of growing the queue and colliding at registration time). `None` never
    /// dedupes.
    fn dedupe_key(&self) -> Option<String> {
        None
    }

    /// Perform the registration. A failed materialization leaves the mount queued for
    /// the next consumer, so implementations must tolerate running again — deregister
    /// the target table name before registering it.
    async fn mount(
        &self,
        session: &CachedDataFusionSession,
        context: &mut ExecutionContext,
    ) -> flow_like_types::Result<()>;
}

#[cfg(feature = "execute")]
#[derive(Clone)]
pub struct CachedDataFusionSession {
    pub ctx: Arc<SessionContext>,
    lance_tables: Arc<Mutex<HashMap<String, LanceTableRegistration>>>,
    pending_mounts: Arc<Mutex<Vec<Arc<dyn DeferredMount>>>>,
    applied_mounts: Arc<Mutex<Vec<AppliedMount>>>,
}

#[cfg(feature = "execute")]
type AppliedMount = (Option<String>, String);

#[cfg(feature = "execute")]
#[derive(Clone)]
struct LanceTableRegistration {
    database: NodeDBConnection,
    generation: u64,
}

#[cfg(feature = "execute")]
impl Cacheable for CachedDataFusionSession {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(feature = "execute")]
impl DataFusionSession {
    /// Load the session and make it fully queryable: queued deferred mounts are applied
    /// and Lance registrations refreshed. Every node that reads from `ctx` must use
    /// this.
    pub async fn load(
        &self,
        context: &mut ExecutionContext,
    ) -> flow_like_types::Result<CachedDataFusionSession> {
        let session = self.load_lazy(context).await?;
        session.materialize(context).await?;
        session.refresh_lance_tables(context).await?;
        Ok(session)
    }

    /// Load the session handle without applying queued mounts. For mount nodes only:
    /// they add work to the session and must not force earlier deferred mounts to run.
    pub async fn load_lazy(
        &self,
        context: &ExecutionContext,
    ) -> flow_like_types::Result<CachedDataFusionSession> {
        let cached = context
            .cache
            .read()
            .await
            .get(self.cache_key.as_str())
            .cloned()
            .ok_or(flow_like_types::anyhow!(
                "DataFusion session not found in cache"
            ))?;
        let session = cached
            .as_any()
            .downcast_ref::<CachedDataFusionSession>()
            .ok_or(flow_like_types::anyhow!(
                "Could not downcast to DataFusion session"
            ))?;
        Ok(session.clone())
    }
}

#[cfg(feature = "execute")]
impl CachedDataFusionSession {
    pub fn new(ctx: SessionContext) -> Self {
        Self {
            ctx: Arc::new(ctx),
            lance_tables: Arc::new(Mutex::new(HashMap::new())),
            pending_mounts: Arc::new(Mutex::new(Vec::new())),
            applied_mounts: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Stable fingerprint of what the session holds or is about to hold: applied and
    /// queued mounts in mount order, plus tracked Lance tables with their generation.
    /// Reads only in-memory state — nothing is materialized and no I/O happens.
    pub async fn content_identity(&self) -> String {
        let mut identity = String::new();
        for (key, description) in self.applied_mounts.lock().await.iter() {
            identity.push_str(&format!(
                "mount\t{}\t{description}\n",
                key.as_deref().unwrap_or("")
            ));
        }
        for mount in self.pending_mounts.lock().await.iter() {
            identity.push_str(&format!(
                "mount\t{}\t{}\n",
                mount.dedupe_key().unwrap_or_default(),
                mount.describe()
            ));
        }
        let lance = self.lance_tables.lock().await;
        let mut tables: Vec<_> = lance
            .iter()
            .map(|(name, registration)| (name.as_str(), registration.generation))
            .collect();
        tables.sort_unstable();
        for (name, generation) in tables {
            identity.push_str(&format!("lance\t{name}\t{generation}\n"));
        }
        identity
    }

    /// Registers `provider` as `table`, replacing whatever is registered under that name.
    ///
    /// The catalog refuses a name it already holds, yet registration nodes legitimately
    /// run again — inside a loop, or when a re-run of the board reuses the named session.
    pub fn replace_table(
        &self,
        table: impl Into<TableReference>,
        provider: Arc<dyn TableProvider>,
    ) -> flow_like_types::Result<()> {
        let table = table.into();
        self.ctx.deregister_table(table.clone())?;
        self.ctx.register_table(table, provider)?;
        Ok(())
    }

    /// Queue a mount to run when the session is next materialized by a consumer. A
    /// queued mount with the same dedupe key is replaced, not duplicated.
    pub async fn defer_mount(&self, mount: Arc<dyn DeferredMount>) {
        let mut pending = self.pending_mounts.lock().await;
        if let Some(key) = mount.dedupe_key() {
            pending.retain(|queued| queued.dedupe_key().as_deref() != Some(key.as_str()));
        }
        pending.push(mount);
    }

    /// Apply queued mounts in the order they were deferred.
    ///
    /// The queue lock is held across the whole drain: two consumers materializing
    /// concurrently must not both run the same mount. A mount leaves the queue only
    /// once it has succeeded — a failed (or cancelled) one stays queued and is retried
    /// by the next consumer, so a transient error cannot silently cost the session a
    /// table. The failure itself propagates with the mount's description attached.
    pub async fn materialize(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        let mut pending = self.pending_mounts.lock().await;
        while let Some(mount) = pending.first().cloned() {
            mount.mount(self, context).await.map_err(|err| {
                flow_like_types::anyhow!("Deferred mount of {} failed: {err}", mount.describe())
            })?;
            pending.remove(0);
            let mut applied = self.applied_mounts.lock().await;
            let key = mount.dedupe_key();
            if key.is_some() {
                applied.retain(|(applied_key, _)| *applied_key != key);
            }
            applied.push((key, mount.describe()));
        }
        Ok(())
    }

    /// Remembers a Lance registration so derived DataFusion providers can be
    /// replaced when credentials rotate or a read-only handle advances its version.
    pub async fn track_lance_table(
        &self,
        table_name: String,
        database: NodeDBConnection,
        generation: u64,
    ) {
        self.lance_tables.lock().await.insert(
            table_name,
            LanceTableRegistration {
                database,
                generation,
            },
        );
    }

    async fn refresh_lance_tables(
        &self,
        context: &mut ExecutionContext,
    ) -> flow_like_types::Result<()> {
        let mut registrations = self.lance_tables.lock().await;
        for (table_name, registration) in registrations.iter_mut() {
            let (cached_db, generation) =
                registration.database.load_with_generation(context).await?;
            // Flush before the generation short-circuit: a writable handle may
            // have buffered rows without a new generation. SQL, including
            // UPDATE/DELETE, must see those rows before it runs, otherwise a
            // later flush could resurrect deleted rows.
            cached_db.ensure_flushed().await?;
            if generation == registration.generation {
                continue;
            }

            let db_guard = cached_db.db.read().await;
            let adapter = db_guard.inner().to_datafusion().await?;
            drop(db_guard);
            // The catalog rejects registering an existing name, so the stale provider
            // must be dropped before the rotated one can take its place.
            self.ctx
                .deregister_table(TableReference::bare(table_name.clone()))?;
            self.ctx
                .register_table(TableReference::bare(table_name.clone()), adapter)?;
            registration.generation = generation;
        }
        Ok(())
    }
}

#[cfg(feature = "execute")]
#[allow(clippy::too_many_arguments)]
pub fn build_session_config(
    target_partitions: i64,
    batch_size: i64,
    repartition_joins: bool,
    repartition_aggregations: bool,
    repartition_sorts: bool,
    coalesce_batches: bool,
    parquet_pruning: bool,
    collect_statistics: bool,
) -> SessionConfig {
    let target_partitions = if target_partitions <= 0 {
        num_cpus::get()
    } else {
        target_partitions as usize
    };

    let batch_size = batch_size.max(1) as usize;

    SessionConfig::new()
        .with_target_partitions(target_partitions)
        .with_batch_size(batch_size)
        .with_repartition_joins(repartition_joins)
        .with_repartition_aggregations(repartition_aggregations)
        .with_repartition_sorts(repartition_sorts)
        .with_coalesce_batches(coalesce_batches)
        .with_collect_statistics(collect_statistics)
        .with_parquet_pruning(parquet_pruning)
        .with_parquet_bloom_filter_pruning(parquet_pruning)
        .with_parquet_page_index_pruning(parquet_pruning)
}

/// DataFusion's default object-store registry maps `file://` to the host
/// filesystem, so tenant- or model-authored SQL such as
/// `CREATE EXTERNAL TABLE … LOCATION 'file:///proc/self/environ'` or
/// `COPY … TO 'file:///…'` would read or write wherever the executor process
/// can. Server-side, only explicitly registered stores (`flowlike://`, mounted
/// object stores) exist; a `file://` URL then fails with DataFusion's own
/// "No suitable object store found" error.
///
/// `memory_limit` caps the bytes all operators of a query may hold at once:
/// sorts and aggregations spill beyond it, and operators that cannot spill fail
/// with "Resources exhausted" instead of growing the process.
#[cfg(feature = "execute")]
fn create_runtime_env(
    environment: ExecutionEnvironment,
    memory_limit: Option<usize>,
) -> Arc<RuntimeEnv> {
    let registry = DefaultObjectStoreRegistry::new();
    if environment == ExecutionEnvironment::Server
        && let Ok(file_scheme) = Url::parse("file:///")
    {
        let _ = registry.deregister_store(&file_scheme);
    }
    let mut builder = RuntimeEnvBuilder::new().with_object_store_registry(Arc::new(registry));
    if let Some(bytes) = memory_limit {
        builder = builder.with_memory_limit(bytes, 1.0);
    }
    builder
        .build_arc()
        .expect("a RuntimeEnv with the default disk manager builds without I/O and cannot fail")
}

/// Every DataFusion session in this crate must be built through here so the
/// server-side `file://` restriction applies to all SQL entry points. Sessions
/// without a `memory_limit` keep DataFusion's unbounded memory pool.
#[cfg(all(feature = "execute", feature = "federation"))]
pub fn create_session_context(
    config: SessionConfig,
    environment: ExecutionEnvironment,
    memory_limit: Option<usize>,
) -> SessionContext {
    let state = SessionStateBuilder::new()
        .with_config(config)
        .with_runtime_env(create_runtime_env(environment, memory_limit))
        .with_optimizer_rules(default_optimizer_rules())
        .with_query_planner(Arc::new(FederatedQueryPlanner::new()))
        .with_default_features()
        .build();

    let context = SessionContext::new_with_state(
        flow_like_storage::databases::df_provider::with_lance_order_pushdown(state),
    );
    flow_like_storage::databases::register_sql_functions(&context);
    context
}

/// Every DataFusion session in this crate must be built through here so the
/// server-side `file://` restriction applies to all SQL entry points. Sessions
/// without a `memory_limit` keep DataFusion's unbounded memory pool.
#[cfg(all(feature = "execute", not(feature = "federation")))]
pub fn create_session_context(
    config: SessionConfig,
    environment: ExecutionEnvironment,
    memory_limit: Option<usize>,
) -> SessionContext {
    let state =
        SessionContext::new_with_config_rt(config, create_runtime_env(environment, memory_limit))
            .state();
    let context = SessionContext::new_with_state(
        flow_like_storage::databases::df_provider::with_lance_order_pushdown(state),
    );
    flow_like_storage::databases::register_sql_functions(&context);
    context
}

#[cfg(all(test, feature = "execute"))]
mod tests {
    use super::*;
    use flow_like_storage::datafusion::execution::memory_pool::MemoryLimit;
    use flow_like_types::tokio;

    const MILLION_ROW_JOIN: &str = "SELECT COUNT(*) AS n FROM generate_series(1, 1000000) a \
                                    JOIN generate_series(1, 1000000) b ON a.value = b.value";

    #[test]
    fn the_memory_pool_carries_the_limit() {
        let bounded = create_session_context(
            SessionConfig::new(),
            ExecutionEnvironment::Server,
            Some(64 << 20),
        );
        assert!(matches!(
            bounded.runtime_env().memory_pool.memory_limit(),
            MemoryLimit::Finite(bytes) if bytes == 64 << 20
        ));

        let unbounded =
            create_session_context(SessionConfig::new(), ExecutionEnvironment::Local, None);
        assert!(matches!(
            unbounded.runtime_env().memory_pool.memory_limit(),
            MemoryLimit::Infinite
        ));
    }

    #[tokio::test]
    async fn a_bounded_session_refuses_operators_beyond_the_limit() {
        let unbounded =
            create_session_context(SessionConfig::new(), ExecutionEnvironment::Local, None);
        let batches = unbounded
            .sql(MILLION_ROW_JOIN)
            .await
            .unwrap()
            .collect()
            .await
            .unwrap();
        let rows: usize = batches.iter().map(|batch| batch.num_rows()).sum();
        assert_eq!(rows, 1);

        let bounded = create_session_context(
            SessionConfig::new(),
            ExecutionEnvironment::Local,
            Some(1 << 20),
        );
        let error = bounded
            .sql(MILLION_ROW_JOIN)
            .await
            .unwrap()
            .collect()
            .await
            .expect_err("a 1 MiB pool cannot hold a million-row hash table");
        assert!(error.to_string().contains("Resources exhausted"), "{error}");
    }

    #[tokio::test]
    async fn server_sessions_cannot_reach_the_host_filesystem() {
        let server =
            create_session_context(SessionConfig::new(), ExecutionEnvironment::Server, None);
        let error = server
            .sql("CREATE EXTERNAL TABLE leak STORED AS CSV LOCATION 'file:///etc/hosts'")
            .await
            .expect_err("file:// is deregistered server-side");
        assert!(
            error.to_string().contains("No suitable object store"),
            "{error}"
        );
    }
}
