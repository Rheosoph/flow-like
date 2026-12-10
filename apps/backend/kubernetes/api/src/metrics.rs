use flow_like_telemetry::http;

pub fn init_telemetry() {
    flow_like_telemetry::init_tracing("flow-like-api");
    flow_like_telemetry::init_prometheus(&[(http::DURATION, http::DURATION_BUCKETS)]);
    http::describe();
    tracing::info!("Prometheus metrics initialized");
}

pub async fn handler() -> String {
    flow_like_telemetry::render_metrics()
}
