pub fn init_telemetry() {
    flow_like_telemetry::init_tracing("flow-like-executor");
    init_metrics();
}

fn init_metrics() {
    flow_like_telemetry::init_prometheus(&[(
        "flow_execution_duration_seconds",
        &[0.1, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0],
    )]);

    metrics::describe_counter!("flow_executions_total", "Total number of flow executions");
    metrics::describe_histogram!(
        "flow_execution_duration_seconds",
        "Flow execution duration in seconds"
    );
    metrics::describe_gauge!("executor_active_jobs", "Number of currently executing jobs");

    tracing::info!("Prometheus metrics initialized");
}

pub async fn handler() -> String {
    flow_like_telemetry::render_metrics()
}
