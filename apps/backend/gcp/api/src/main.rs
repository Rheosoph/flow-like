#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use axum::{Router, routing::get};
use flow_like_api::cache::sweeper::{CacheSweeperConfig, spawn_cache_sweeper_for};
use flow_like_api::channel::{ChannelSweeperConfig, spawn_channel_sweeper};
use flow_like_api::execution::{
    RunSweeperConfig, spawn_regression_suites_worker, spawn_run_sweeper,
};
use flow_like_api::telemetry::{
    TelemetryAlertConfig, TelemetryRollupConfig, TelemetrySweeperConfig,
    spawn_telemetry_alert_evaluator, spawn_telemetry_rollup, spawn_telemetry_sweeper,
};
use flow_like_api::{construct_router_with_cors, state::State};
use flow_like_catalog::get_catalog;
use flow_like_secrets::{ExposeSecret, SecretRef};
use std::{future::IntoFuture, sync::Arc};

mod config;
mod health;
use flow_like_gcp_data::postgres;
mod storage;

const REQUIRED_SECRETS: &[(&str, usize)] = &[
    ("BACKEND_KEY", 64),
    ("BACKEND_PUB", 64),
    ("BACKEND_KID", 8),
    ("SINK_SECRET", 32),
    ("SINK_TOKEN_ENCRYPTION_KEY", 32),
    ("MAINTENANCE_TOKEN", 32),
];

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Validate the environment before telemetry exporters open sockets.
    config::reject_forbidden_environment()?;
    metrics_endpoint::init_telemetry();
    flow_like_api::audit::worker::bucket::ensure_api_only()?;

    let config = config::Config::from_env()?;
    let postgres_config = postgres::IamPostgresConfig::from_env()?;
    // Cloud Run puts no instance identifier in the structured log payload, so
    // without a per-process id the staggered drain windows of several replicas
    // are indistinguishable in one log stream — which is exactly the situation
    // the jitter in the token lifecycle creates on purpose.
    let boot_id = uuid::Uuid::new_v4();
    tracing::info!(
        boot_id = %boot_id,
        project_id = %config.project_id,
        postgres_host = %postgres_config.host,
        postgres_database = %postgres_config.database,
        content_bucket = %config.content_bucket,
        meta_bucket = %config.meta_bucket,
        cdn_bucket = %config.cdn_bucket,
        log_bucket = %config.log_bucket,
        locked_bucket = config.locked_bucket.as_deref().unwrap_or("disabled"),
        cors_origin_count = config.cors_origin_count(),
        "starting Flow-Like GCP API"
    );

    let managed_database = postgres::connect(&postgres_config).await?;
    tracing::info!(
        token_lifetime_seconds = managed_database.lifecycle.remaining_seconds(),
        tls_mode = "verify-full",
        "connected to Cloud SQL with IAM database authentication"
    );

    let catalog = get_catalog();
    let cdn_store = storage::create_cdn_store(&config)?;
    let state = Arc::new(
        State::new_with_database(
            Arc::new(catalog),
            Arc::new(cdn_store),
            Some(config.secret_store_config()),
            managed_database.connection.clone(),
            None,
        )
        .await,
    );

    validate_security_prerequisites(&state).await?;

    let _run_sweeper = spawn_run_sweeper(
        flow_like_api::audit::ExecutionAuditContext::from(&state),
        RunSweeperConfig::from_env(),
    );
    let _regression_suites = spawn_regression_suites_worker(state.clone());
    let _payments_worker = flow_like_api::payments::worker::spawn(state.clone());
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
    let _table_maintenance =
        flow_like_api::table_maintenance::spawn_table_maintenance(state.clone());
    let _device_certificate_sweeper =
        flow_like_api::spawn_device_certificate_sweeper(state.clone());
    let _channel_sweeper = spawn_channel_sweeper(
        Arc::new(state.db.clone()),
        state.db_dialect,
        ChannelSweeperConfig::from_env(),
    );
    let _teams_sweeper = flow_like_api::teams::spawn_sweeper(state.clone());
    let _cache_sweeper =
        spawn_cache_sweeper_for(&state.cache, CacheSweeperConfig::from_env()).await;
    let _telemetry_rollup = spawn_telemetry_rollup(
        Arc::new(state.db.clone()),
        TelemetryRollupConfig::from_env(),
    );
    let _telemetry_sweeper = spawn_telemetry_sweeper(
        Arc::new(state.db.clone()),
        state.db_dialect,
        TelemetrySweeperConfig::from_env(),
    );
    let _telemetry_alerts =
        spawn_telemetry_alert_evaluator(state.clone(), TelemetryAlertConfig::from_env());

    let health = health::HealthState::new(state.db.clone());
    // Cloud Run publishes exactly one container port per service, so the second
    // listener the Azure image binds on METRICS_PORT would be unreachable here.
    // Prometheus is mounted on the serving router instead. `/metrics` is
    // deliberately absent from the load balancer's URL map and Cloud Run ingress
    // is restricted to the load balancer, so the route stays reachable only from
    // inside the project — keep it out of the URL map.
    let app = Router::new()
        .merge(construct_router_with_cors(state, config.cors_layer()))
        .merge(health::routes(health.clone()))
        .route("/metrics", get(metrics_endpoint::handler));

    let api_address = format!("0.0.0.0:{}", config.port);
    let api_listener = tokio::net::TcpListener::bind(&api_address).await?;

    tracing::info!(address = %api_address, "GCP API is listening");

    let (shutdown_sender, mut shutdown_receiver) = tokio::sync::watch::channel(false);

    let lifecycle_controller = managed_database.lifecycle.clone();
    let token_health = health.clone();
    let token_shutdown = shutdown_sender.clone();
    tokio::spawn(async move {
        lifecycle_controller.wait_until_drain().await;
        token_health.begin_drain();
        tracing::warn!(
            boot_id = %boot_id,
            token_lifetime_seconds = lifecycle_controller.remaining_seconds(),
            drain_seconds = postgres::READINESS_DRAIN_SECONDS,
            "Cloud SQL IAM token entered its safety window; readiness is now closed"
        );
        // Long enough for the load balancer's health check to observe the closed
        // readiness endpoint and stop steering new requests at this instance
        // before the listener goes away.
        tokio::time::sleep(std::time::Duration::from_secs(
            postgres::READINESS_DRAIN_SECONDS,
        ))
        .await;
        let _ = token_shutdown.send(true);
    });

    let signal_health = health.clone();
    tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        signal_health.begin_drain();
        // No drain sleep on this path. Cloud Run sends SIGTERM roughly ten
        // seconds before SIGKILL and has already taken the instance out of
        // rotation by then, so waiting out READINESS_DRAIN_SECONDS would
        // guarantee the hard kill lands in the middle of a request instead of
        // preventing it.
        tracing::warn!(boot_id = %boot_id, "received a termination signal; draining");
        let _ = shutdown_sender.send(true);
    });

    let api_server = axum::serve(api_listener, app)
        .with_graceful_shutdown(async move {
            while !*shutdown_receiver.borrow() {
                if shutdown_receiver.changed().await.is_err() {
                    break;
                }
            }
        })
        .into_future();
    let hard_stop = managed_database.lifecycle.wait_until_hard_stop();
    tokio::pin!(api_server, hard_stop);

    tokio::select! {
        result = &mut api_server => result?,
        _ = &mut hard_stop => {
            tracing::error!(
                boot_id = %boot_id,
                graceful_shutdown_seconds = postgres::GRACEFUL_SHUTDOWN_SECONDS,
                "forcing instance rotation before the Cloud SQL IAM token expires"
            );
        }
    }

    Ok(())
}

async fn validate_security_prerequisites(state: &State) -> Result<(), StartupError> {
    for (name, minimum_length) in REQUIRED_SECRETS {
        let secret = state
            .secrets
            .get_secret_string(&SecretRef::new(*name))
            .await
            .map_err(|error| {
                StartupError(format!(
                    "required Secret Manager secret {name} could not be resolved: {error}"
                ))
            })?;
        let value = secret.expose_secret();

        if value.trim().is_empty() || value.len() < *minimum_length {
            return Err(StartupError(format!(
                "required Secret Manager secret {name} must contain at least {minimum_length} bytes"
            )));
        }
    }

    if !flow_like_api::execution::is_jwt_configured() {
        return Err(StartupError(
            "BACKEND_KEY and BACKEND_PUB did not initialize a backend JWT keypair".to_string(),
        ));
    }

    validate_channel_transport(state)?;

    Ok(())
}

/// The issuer degrades to HTTP when a transport's settings or secrets are unusable; a revision
/// that asked for the Realtime Database transport must not come up silently on the fallback.
fn validate_channel_transport(state: &State) -> Result<(), StartupError> {
    let requested = flow_like_api::channel::ChannelBackend::parse(
        std::env::var("CHANNEL_TRANSPORT").ok().as_deref(),
    )
    .map_err(StartupError)?;
    if state.channels.backend() != &requested {
        return Err(StartupError(format!(
            "CHANNEL_TRANSPORT={} could not be initialized; check CHANNEL_FIREBASE_DATABASE_URL, \
             CHANNEL_FIREBASE_API_KEY and the Secret Manager secret CHANNEL_FIREBASE_SERVICE_ACCOUNT",
            requested.transport()
        )));
    }
    Ok(())
}

#[cfg(unix)]
async fn wait_for_shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};

    let terminate = signal(SignalKind::terminate());
    match terminate {
        Ok(mut terminate) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(not(unix))]
async fn wait_for_shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[derive(Debug)]
struct StartupError(String);

impl std::fmt::Display for StartupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for StartupError {}

mod metrics_endpoint {
    pub fn init_telemetry() {
        flow_like_telemetry::gcp::init_tracing(
            "flow-like-gcp-api",
            flow_like_api::warn_env_filter(),
        );
        init_metrics();
    }

    fn init_metrics() {
        flow_like_telemetry::init_prometheus(&[(
            "http_request_duration_seconds",
            &[
                0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
            ],
        )]);
        metrics::describe_counter!("http_requests_total", "Total number of HTTP requests");
        metrics::describe_histogram!(
            "http_request_duration_seconds",
            "HTTP request duration in seconds"
        );
        metrics::describe_gauge!("api_active_connections", "Number of active connections");
    }

    pub async fn handler() -> String {
        flow_like_telemetry::render_metrics()
    }
}
