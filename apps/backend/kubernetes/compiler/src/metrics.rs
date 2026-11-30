pub fn init_telemetry() {
    flow_like_telemetry::init_tracing("flow-like-compiler");
    init_metrics();
}

fn init_metrics() {
    flow_like_telemetry::init_prometheus(&[(
        "compilation_duration_seconds",
        &[0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0],
    )]);

    metrics::describe_counter!("compilations_total", "Total number of WASM compilations");
    metrics::describe_histogram!(
        "compilation_duration_seconds",
        "WASM compilation duration in seconds"
    );

    tracing::info!("Prometheus metrics initialized");
}

pub async fn handler() -> String {
    flow_like_telemetry::render_metrics()
}
