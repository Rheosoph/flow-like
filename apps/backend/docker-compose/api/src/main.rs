#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use axum::{
    Router,
    body::Body,
    extract::MatchedPath,
    http::Request,
    middleware::{self, Next},
    response::IntoResponse,
};
use flow_like_api::cache::sweeper::{CacheSweeperConfig, spawn_cache_sweeper_for};
use flow_like_api::channel::{ChannelSweeperConfig, spawn_channel_sweeper};
use flow_like_api::execution::{
    RunSweeperConfig, spawn_regression_suites_worker, spawn_run_sweeper,
};
use flow_like_api::telemetry::{
    TelemetryAlertConfig, TelemetryRollupConfig, TelemetrySweeperConfig,
    spawn_telemetry_alert_evaluator, spawn_telemetry_rollup, spawn_telemetry_sweeper,
};
use flow_like_api::{construct_router, state::State};
use flow_like_catalog::get_catalog;
use hardening::{cors_from_env, shutdown};
use std::{sync::Arc, time::Instant};

mod config;
#[path = "../../../shared/api_hardening.rs"]
mod hardening;
mod metrics;
mod secrets;
mod storage;

async fn metrics_middleware(request: Request<Body>, next: Next) -> impl IntoResponse {
    let path = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "unmatched".to_string());
    let method = request.method().to_string();

    let start = Instant::now();
    let response = next.run(request).await;
    let duration = start.elapsed().as_secs_f64();

    let status = response.status().as_u16().to_string();

    metrics::counter!(
        "http_requests_total",
        "method" => method.clone(),
        "path" => path.clone(),
        "status" => status.clone()
    )
    .increment(1);

    metrics::histogram!("http_request_duration_seconds", "method" => method, "path" => path)
        .record(duration);

    response
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    secrets::load()?;
    flow_like_api::audit::worker::bucket::ensure_api_only()?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(serve())
}

async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    metrics::init_telemetry();

    tracing::info!("Starting Flow-Like Docker Compose API Service");

    let config = config::Config::from_env()?;
    tracing::info!("Loaded configuration: provider={}", config.provider());

    for name in ["SINK_TOKEN_ENCRYPTION_KEY", "MAINTENANCE_TOKEN"] {
        if std::env::var(name)
            .ok()
            .is_none_or(|value| value.trim().len() < 32)
        {
            return Err(format!("{name} must be configured with at least 32 bytes").into());
        }
    }
    let cors = cors_from_env()?;

    let catalog = get_catalog();

    let cdn_bucket = storage::create_cdn_store(&config)?;

    let state = Arc::new(State::new(Arc::new(catalog), Arc::new(cdn_bucket), None).await);

    let requested = flow_like_api::channel::ChannelBackend::parse(
        std::env::var("CHANNEL_TRANSPORT").ok().as_deref(),
    )?;
    if state.channels.backend() != &requested {
        return Err("Configured channel transport failed to initialize".into());
    }

    if !flow_like_api::execution::is_jwt_configured() {
        return Err("backend JWT signing keys were not initialized".into());
    }
    // Decode success alone does not establish that these keys form a pair.
    let token_type = flow_like_api::backend_jwt::TokenType::User;
    let time = flow_like_api::backend_jwt::make_time_claims(token_type, Some(60));
    let probe = serde_json::json!({
        "sub": "startup-key-check", "typ": token_type,
        "iss": flow_like_api::backend_jwt::issuer(), "aud": token_type.audience(),
        "iat": time.iat, "nbf": time.nbf, "exp": time.exp,
    });
    let signed = flow_like_api::backend_jwt::sign(&probe)?;
    flow_like_api::backend_jwt::verify::<serde_json::Value>(&signed, token_type)?;

    let _sweeper_handle = spawn_run_sweeper(
        flow_like_api::audit::ExecutionAuditContext::from(&state),
        RunSweeperConfig::from_env(),
    );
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
    let _storage_reconciler =
        flow_like_api::storage_reconciler::spawn_storage_reconciler(state.clone());
    let _table_maintenance =
        flow_like_api::table_maintenance::spawn_table_maintenance(state.clone());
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

    let app = Router::new()
        .merge(construct_router(state.clone()))
        .route(
            "/ready",
            axum::routing::get({
                let state = state.clone();
                move || {
                    let state = state.clone();
                    async move {
                        let check = async {
                            state.db.ping().await.map_err(|_| ())?;
                            let store =
                                flow_like_api::execution::state::StateStoreConfig::default()
                                    .with_db(Arc::new(state.db.clone()));
                            let store = flow_like_api::execution::state::create_state_store(store)
                                .await
                                .map_err(|_| ())?;
                            store.get_run("__readiness_probe__").await.map_err(|_| ())?;
                            Ok::<_, ()>(())
                        };
                        match tokio::time::timeout(std::time::Duration::from_secs(3), check).await {
                            Ok(Ok(())) => axum::http::StatusCode::OK,
                            _ => axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        }
                    }
                }
            }),
        )
        .layer(middleware::from_fn(metrics_middleware))
        .layer(cors);

    let metrics_port = std::env::var("METRICS_PORT").unwrap_or_else(|_| "9090".to_string());
    let metrics_app = Router::new().route("/metrics", axum::routing::get(metrics::handler));

    let addr = format!("0.0.0.0:{}", config.port);
    let metrics_addr = format!("0.0.0.0:{}", metrics_port);

    tracing::info!("API listening on {}", addr);
    tracing::info!("Metrics listening on {}", metrics_addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    let metrics_listener = tokio::net::TcpListener::bind(&metrics_addr).await?;

    tokio::try_join!(
        async {
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown())
                .await
        },
        async {
            axum::serve(metrics_listener, metrics_app)
                .with_graceful_shutdown(shutdown())
                .await
        },
    )?;

    Ok(())
}
