pub fn init_telemetry() {
    flow_like_telemetry::init_tracing("flow-like-runtime");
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
    metrics::describe_counter!("http_requests_total", "Total HTTP requests");
    metrics::describe_histogram!(
        "http_request_duration_seconds",
        "HTTP request duration in seconds"
    );

    tracing::info!("Prometheus metrics initialized");
}

pub async fn handler() -> String {
    flow_like_telemetry::render_metrics()
}

pub fn record_execution(status: &str, duration_secs: f64) {
    metrics::counter!("flow_executions_total", "status" => status.to_string()).increment(1);
    metrics::histogram!("flow_execution_duration_seconds", "status" => status.to_string())
        .record(duration_secs);
}

pub fn set_active_jobs(count: usize) {
    metrics::gauge!("executor_active_jobs").set(count as f64);
}

pub fn record_http_request(method: &str, path: &str, status: u16, duration_secs: f64) {
    metrics::counter!("http_requests_total",
        "method" => method.to_string(),
        "path" => path.to_string(),
        "status" => status.to_string()
    )
    .increment(1);
    metrics::histogram!("http_request_duration_seconds",
        "method" => method.to_string(),
        "path" => path.to_string()
    )
    .record(duration_secs);
}
