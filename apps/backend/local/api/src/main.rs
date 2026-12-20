#[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), target_os = "ios")))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use dotenv::dotenv;
use flow_like_api::audit::worker::{
    self as audit_worker, AuditWorkerContext, bucket as audit_bucket,
};
use flow_like_api::axum;
use flow_like_api::cache::sweeper::{CacheSweeperConfig, spawn_cache_sweeper_for};
use flow_like_api::channel::{ChannelSweeperConfig, spawn_channel_sweeper};
use flow_like_api::construct_router;
use flow_like_api::execution::{
    RunSweeperConfig, spawn_regression_suites_worker, spawn_run_sweeper,
};
#[cfg(feature = "dsql")]
use flow_like_api::state::DbDialect;
use flow_like_api::state::State;
use flow_like_api::telemetry::{
    SpanExportConfig, TelemetryAlertConfig, TelemetryRollupConfig, TelemetrySweeperConfig,
    spawn_telemetry_alert_evaluator, spawn_telemetry_rollup, spawn_telemetry_sweeper,
    telemetry_span_layer,
};
use flow_like_catalog::get_catalog;
use flow_like_secrets::{
    EnvProviderConfig, ExposeSecret, ProviderConfig, SecretRef, SecretStore, SecretStoreConfig,
};
use flow_like_storage::object_store::aws::AmazonS3Builder;
use flow_like_types::tokio;
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{SocketAddr, ToSocketAddrs},
    sync::Arc,
    time::Duration,
};
use tracing_subscriber::prelude::*;

#[flow_like_types::tokio::main]
async fn main() {
    dotenv().ok();

    // Converts closed spans into internal telemetry rows. Stays inert until the
    // exporter is spawned below, and disarms itself when telemetry is disabled.
    let (span_layer, span_exporter) = telemetry_span_layer(SpanExportConfig::from_env());

    let env_filter = flow_like_api::info_env_filter();

    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(env_filter))
        .with(span_layer)
        .init();

    let secret_prefix = std::env::var("SECRET_PREFIX").ok();
    let secret_config =
        SecretStoreConfig::default().with_provider(ProviderConfig::Env(EnvProviderConfig {
            prefix: secret_prefix,
        }));
    let secrets =
        Arc::new(SecretStore::new(secret_config.clone()).expect("Failed to create secret store"));

    let cdn_bucket = std::env::var("CDN_BUCKET_NAME").unwrap();
    let cdn_bucket_endpoint = std::env::var("CDN_BUCKET_ENDPOINT").ok();
    let cdn_bucket_access_key = std::env::var("CDN_BUCKET_ACCESS_KEY_ID").ok();
    let cdn_bucket_secret_key = secrets
        .get_secret_string(&SecretRef::new("CDN_BUCKET_SECRET_ACCESS_KEY"))
        .await
        .ok()
        .map(|s| s.expose_secret().to_string());

    let mut cdn_bucket = AmazonS3Builder::new().with_bucket_name(cdn_bucket);
    if let Some(endpoint) = cdn_bucket_endpoint
        && !endpoint.is_empty()
    {
        cdn_bucket = cdn_bucket.with_endpoint(endpoint);
    }

    if let (Some(access_key), Some(secret_key)) = (cdn_bucket_access_key, cdn_bucket_secret_key)
        && !access_key.is_empty()
        && !secret_key.is_empty()
    {
        cdn_bucket = cdn_bucket.with_access_key_id(access_key);
        cdn_bucket = cdn_bucket.with_secret_access_key(secret_key);
    }

    let cdn_bucket =
        flow_like_storage::files::store::FlowLikeStore::AWS(Arc::new(cdn_bucket.build().unwrap()));

    let catalog = Arc::new(get_catalog());
    let cdn_bucket = Arc::new(cdn_bucket);

    // A DSQL endpoint selects IAM-token connectivity; anything else keeps the
    // `DATABASE_URL` path of every other deployment target untouched.
    #[cfg(feature = "dsql")]
    let (state, _dsql) = match flow_like_aws_data::dsql::DsqlConfig::from_env()
        .expect("invalid Aurora DSQL configuration")
    {
        Some(config) => {
            let database = flow_like_aws_data::dsql::connect_as(&config, "flow-like-local-api")
                .await
                .expect("failed to connect to Aurora DSQL");
            // This process is long lived and its clock never freezes, so the
            // token rotates on a timer instead of per request the way the
            // Lambda entrypoints do.
            let refresh = database.spawn_background_refresh();
            let state = Arc::new(
                State::new_with_database(
                    catalog,
                    cdn_bucket,
                    Some(secret_config),
                    database.connection.clone(),
                    Some(DbDialect::Dsql),
                )
                .await,
            );
            (state, Some((database, refresh)))
        }
        None => (
            Arc::new(State::new(catalog, cdn_bucket, Some(secret_config)).await),
            None,
        ),
    };

    #[cfg(not(feature = "dsql"))]
    let state = Arc::new(State::new(catalog, cdn_bucket, Some(secret_config)).await);

    let _sweeper_handle = spawn_run_sweeper(
        flow_like_api::audit::ExecutionAuditContext::from(&state),
        RunSweeperConfig::from_env(),
    );
    let _audit_worker = if audit_bucket::in_process_worker_enabled() {
        let context =
            AuditWorkerContext::from_state(&state).expect("audit worker configuration is invalid");
        Some(audit_worker::spawn(
            Arc::new(context),
            audit_worker::TICK_INTERVAL,
        ))
    } else {
        None
    };
    let _regression_suites_handle = spawn_regression_suites_worker(state.clone());
    let _payments_worker = flow_like_api::payments::worker::spawn(state.clone());
    let _quota_recovery = flow_like_api::quota::spawn_recovery(state.clone());
    let _deletion_worker = flow_like_api::deletion::spawn_deletion_worker(
        state.clone(),
        flow_like_api::deletion::DeletionWorkerConfig::from_env(),
    );
    let _bot_turn_worker = flow_like_api::bot_host::spawn_worker(
        state.clone(),
        flow_like_api::bot_host::WorkerConfig::from_env(),
    );
    let _package_license_sweeper = flow_like_api::package_license::spawn_sweeper(state.clone());
    let _dormant_schedule_sweeper = flow_like_api::app_activity::spawn_sweeper(state.clone());
    let _execution_usage_rollup = flow_like_api::execution_usage_rollup::spawn(state.clone());
    let _device_certificate_sweeper =
        flow_like_api::spawn_device_certificate_sweeper(state.clone());
    let _channel_sweeper_handle = spawn_channel_sweeper(
        Arc::new(state.db.clone()),
        state.db_dialect,
        ChannelSweeperConfig::from_env(),
    );
    let _teams_sweeper_handle = flow_like_api::teams::spawn_sweeper(state.clone());

    // Only spawns for backends without native expiry; the others no-op and log why.
    let _cache_sweeper_handle =
        spawn_cache_sweeper_for(&state.cache, CacheSweeperConfig::from_env()).await;

    // Spawned before the sweeper so the aggregates lead the deletions. The
    // ordering guarantee itself lives in the sweeper, which clamps every raw
    // retention cutoff to the last fully rolled-up day.
    let _telemetry_rollup_handle = spawn_telemetry_rollup(
        Arc::new(state.db.clone()),
        TelemetryRollupConfig::from_env(),
    );

    let _telemetry_sweeper_handle = spawn_telemetry_sweeper(
        Arc::new(state.db.clone()),
        state.db_dialect,
        TelemetrySweeperConfig::from_env(),
    );

    let _telemetry_alert_handle =
        spawn_telemetry_alert_evaluator(state.clone(), TelemetryAlertConfig::from_env());

    let _span_exporter_handle = span_exporter.spawn_for_state(&state);

    let app = construct_router(state);

    let port = std::env::var("API_PORT").unwrap_or_else(|_| "8080".to_string());
    let port: u16 = port.parse().expect("API_PORT must be a valid port number");
    let listener = match create_listener(format!("0.0.0.0:{}", port)) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("Failed to bind to port {}: {:?}", port, err);
            return;
        }
    };
    axum::serve(listener, app).await.unwrap();
}

fn create_listener<A: ToSocketAddrs>(
    addr: A,
) -> io::Result<flow_like_types::tokio::net::TcpListener> {
    let mut addrs = addr.to_socket_addrs()?;
    let addr = addrs.next().unwrap();
    let listener = match &addr {
        SocketAddr::V4(_) => Socket::new(Domain::IPV4, Type::STREAM, None)?,
        SocketAddr::V6(_) => Socket::new(Domain::IPV6, Type::STREAM, None)?,
    };

    listener.set_nonblocking(true)?;
    listener.set_reuse_address(true)?;
    listener.set_linger(Some(Duration::from_secs(0)))?;
    listener.bind(&addr.into())?;
    listener.listen(i32::MAX)?;

    let listener = std::net::TcpListener::from(listener);
    let listener = flow_like_types::tokio::net::TcpListener::from_std(listener)?;
    Ok(listener)
}
