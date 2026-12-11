//! Process telemetry shared by the container backends.
//!
//! Traces export over OTLP when `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or
//! `OTEL_EXPORTER_OTLP_ENDPOINT` is set; metrics go to a process-wide Prometheus
//! recorder that the backend's `/metrics` route renders with [`render_metrics`].

use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::trace::SdkTracerProvider;
use std::sync::OnceLock;
use std::time::Duration;
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, util::SubscriberInitExt};

pub const OTLP_ENDPOINT_VARS: [&str; 2] = [
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "OTEL_EXPORTER_OTLP_ENDPOINT",
];
pub const OTLP_TIMEOUT_VARS: [&str; 2] = [
    "OTEL_EXPORTER_OTLP_TRACES_TIMEOUT",
    "OTEL_EXPORTER_OTLP_TIMEOUT",
];
pub const DEFAULT_OTLP_EXPORT_TIMEOUT: Duration = Duration::from_millis(10_000);

#[cfg(feature = "gcp")]
pub mod gcp;
#[cfg(feature = "http")]
pub mod http;

static PROMETHEUS_HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();

/// The first non-empty OTLP traces endpoint variable, with its name.
pub fn resolve_otlp_endpoint() -> Option<(&'static str, String)> {
    OTLP_ENDPOINT_VARS.into_iter().find_map(|name| {
        let value = std::env::var(name).ok()?;
        let value = value.trim();
        (!value.is_empty()).then(|| (name, value.to_string()))
    })
}

/// The OTel specification, and opentelemetry-otlp since 0.28, read these as
/// milliseconds; 0.27 read them as seconds. Resolved here and passed to the
/// builder explicitly so the value cannot change meaning under the process.
/// The second value is a warning to log once the subscriber is installed.
pub fn resolve_otlp_export_timeout() -> (Duration, Option<String>) {
    for name in OTLP_TIMEOUT_VARS {
        let Ok(raw) = std::env::var(name) else {
            continue;
        };
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        return match raw.parse::<u64>() {
            Ok(millis) => (Duration::from_millis(millis), None),
            Err(_) => (
                DEFAULT_OTLP_EXPORT_TIMEOUT,
                Some(format!(
                    "{name}={raw:?} is not a whole number of milliseconds; using {}ms",
                    DEFAULT_OTLP_EXPORT_TIMEOUT.as_millis()
                )),
            ),
        };
    }
    (DEFAULT_OTLP_EXPORT_TIMEOUT, None)
}

/// Why tracing is off when no endpoint variable is set.
pub fn missing_otlp_endpoint_reason() -> String {
    format!(
        "neither {} nor {} is set",
        OTLP_ENDPOINT_VARS[0], OTLP_ENDPOINT_VARS[1]
    )
}

pub(crate) enum TracingSetup {
    Enabled {
        tracer: opentelemetry_sdk::trace::Tracer,
        endpoint: String,
        endpoint_var: &'static str,
        timeout: Duration,
    },
    Disabled(String),
}

/// Installs the global subscriber: formatted logs filtered by `RUST_LOG`, plus
/// OTLP span export under `tracer_name` when an endpoint is configured. A missing
/// or unbuildable exporter leaves tracing disabled and logs the reason.
pub fn init_tracing(tracer_name: &'static str) {
    init_tracing_with(tracer_name, EnvFilter::from_default_env(), None);
}

/// [`init_tracing`] with the caller's log filter. `required_by` names the
/// setting that makes tracing mandatory (e.g. `"AZURE_REQUIRE_OTEL=true"`): with
/// it, a missing endpoint or an exporter that cannot be built panics instead of
/// leaving tracing disabled.
pub fn init_tracing_with(
    tracer_name: &'static str,
    env_filter: EnvFilter,
    required_by: Option<&str>,
) {
    let fmt_layer = tracing_subscriber::fmt::layer();
    let (setup, timeout_warning) = otlp_tracer(tracer_name, required_by);

    match setup {
        TracingSetup::Enabled {
            tracer,
            endpoint,
            endpoint_var,
            timeout,
        } => {
            tracing_subscriber::registry()
                .with(fmt_layer)
                .with(env_filter)
                .with(tracing_opentelemetry::layer().with_tracer(tracer))
                .init();
            if let Some(warning) = timeout_warning {
                tracing::warn!("{warning}");
            }
            tracing::info!(
                "OpenTelemetry tracing enabled (endpoint={endpoint} from {endpoint_var}, export timeout={}ms)",
                timeout.as_millis()
            );
        }
        TracingSetup::Disabled(reason) => {
            tracing_subscriber::registry()
                .with(fmt_layer)
                .with(env_filter)
                .init();
            if let Some(warning) = timeout_warning {
                tracing::warn!("{warning}");
            }
            tracing::info!("OpenTelemetry tracing disabled ({reason})");
        }
    }
}

fn otlp_tracer(
    tracer_name: &'static str,
    required_by: Option<&str>,
) -> (TracingSetup, Option<String>) {
    let (timeout, timeout_warning) = resolve_otlp_export_timeout();
    let Some((endpoint_var, endpoint)) = resolve_otlp_endpoint() else {
        if let Some(setting) = required_by {
            panic!(
                "{setting} requires {} or {}",
                OTLP_ENDPOINT_VARS[0], OTLP_ENDPOINT_VARS[1]
            )
        }
        return (
            TracingSetup::Disabled(missing_otlp_endpoint_reason()),
            timeout_warning,
        );
    };

    let exporter = match opentelemetry_otlp::SpanExporter::builder()
        .with_tonic()
        .with_endpoint(&endpoint)
        .with_timeout(timeout)
        .build()
    {
        Ok(exporter) => exporter,
        Err(error) if required_by.is_some() => {
            panic!("required OTLP exporter could not initialize: {error}")
        }
        Err(error) => {
            return (
                TracingSetup::Disabled(format!(
                    "the OTLP exporter for {endpoint_var}={endpoint} could not be built: {error}"
                )),
                timeout_warning,
            );
        }
    };

    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .build();
    let tracer = provider.tracer(tracer_name);
    opentelemetry::global::set_tracer_provider(provider);

    (
        TracingSetup::Enabled {
            tracer,
            endpoint,
            endpoint_var,
            timeout,
        },
        timeout_warning,
    )
}

/// Installs the process-wide Prometheus recorder with explicit buckets for the
/// named histograms. Panics when called twice or with invalid buckets.
pub fn init_prometheus(histogram_buckets: &[(&str, &[f64])]) {
    let builder =
        histogram_buckets
            .iter()
            .fold(PrometheusBuilder::new(), |builder, (name, buckets)| {
                builder
                    .set_buckets_for_metric(Matcher::Full((*name).to_string()), buckets)
                    .expect("Prometheus histogram buckets must be valid")
            });
    let handle = builder
        .install_recorder()
        .expect("failed to install Prometheus recorder");
    PROMETHEUS_HANDLE
        .set(handle)
        .expect("metrics already initialized");
}

/// The Prometheus text exposition of every recorded metric.
pub fn render_metrics() -> String {
    PROMETHEUS_HANDLE
        .get()
        .expect("metrics not initialized")
        .render()
}
