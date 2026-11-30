use tracing_subscriber::EnvFilter;

pub fn init_telemetry() {
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("info")
            .add_directive("hyper=warn".parse().expect("valid filter"))
            .add_directive("rustls=warn".parse().expect("valid filter"))
            .add_directive("tokio=warn".parse().expect("valid filter"))
    });
    flow_like_telemetry::gcp::init_tracing("flow-like-gcp-executor", env_filter);
    init_metrics();
}

/// The recorder is process-global: anything in the executor's dependency tree
/// that records through the `metrics` facade lands on `/metrics`. Today the
/// only producer is the request middleware in main.rs, so only that series is
/// described — describing series nothing records, as the Kubernetes executor
/// does, only advertises metrics a dashboard can never draw.
fn init_metrics() {
    flow_like_telemetry::init_prometheus(&[]);
    metrics::describe_counter!(
        "http_requests_total",
        "Total number of HTTP requests, by matched route, method and response status"
    );
}

/// One increment per response, keyed by the *matched* route rather than the
/// raw path so a probe of unmatched URLs cannot mint unbounded label values.
/// Only a counter is recorded on purpose: `/execute/sse` and `/execute/stream`
/// return their headers before the run finishes, so a duration measured at the
/// middleware would time the response start, not the execution, and reporting
/// it under `http_request_duration_seconds` would be a number that lies for the
/// two endpoints the API actually calls.
pub fn record_request(route: &str, method: &str, status: u16) {
    metrics::counter!(
        "http_requests_total",
        "route" => route.to_owned(),
        "method" => method.to_owned(),
        "status" => status.to_string()
    )
    .increment(1);
}

pub async fn metrics_handler() -> String {
    flow_like_telemetry::render_metrics()
}
