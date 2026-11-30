pub use metrics::{counter, histogram};

pub fn init_telemetry() {
    flow_like_telemetry::init_tracing("flow-like-api");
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

    tracing::info!("Prometheus metrics initialized");
}

pub async fn handler() -> String {
    flow_like_telemetry::render_metrics()
}
