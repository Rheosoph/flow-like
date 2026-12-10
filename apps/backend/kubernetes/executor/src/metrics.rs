use axum::{body::Body, extract::MatchedPath, http::Request, middleware::Next, response::Response};
use flow_like_telemetry::http;
use std::time::Instant;

pub fn init_telemetry() {
    flow_like_telemetry::init_tracing("flow-like-executor");
    flow_like_telemetry::init_prometheus(&[
        (
            "flow_execution_duration_seconds",
            &[0.1, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0],
        ),
        (http::DURATION, http::DURATION_BUCKETS),
    ]);
    http::describe();
    metrics::describe_counter!("flow_executions_total", "Total number of flow executions");
    metrics::describe_histogram!(
        "flow_execution_duration_seconds",
        metrics::Unit::Seconds,
        "Flow execution duration in seconds"
    );
    metrics::describe_gauge!("executor_active_jobs", "Number of currently executing jobs");
    tracing::info!("Prometheus metrics initialized");
}

pub async fn handler() -> String {
    flow_like_telemetry::render_metrics()
}

/// `/execute` awaits the whole run, so its sample is the run. The streaming
/// routes return at the first event, so theirs reads as time to first event;
/// the run's full duration is in the API's run record.
pub async fn track_executions(request: Request<Body>, next: Next) -> Response {
    let is_execution = request
        .extensions()
        .get::<MatchedPath>()
        .is_some_and(|path| path.as_str().starts_with("/execute"));
    if !is_execution {
        return next.run(request).await;
    }
    let started = Instant::now();
    let active = ActiveJob::start();
    let response = next.run(request).await;
    drop(active);
    let status = if response.status().is_success() {
        "success"
    } else {
        "error"
    };
    metrics::counter!("flow_executions_total", "status" => status, "backend" => "kubernetes")
        .increment(1);
    metrics::histogram!("flow_execution_duration_seconds", "status" => status)
        .record(started.elapsed().as_secs_f64());
    response
}

/// Decrements on drop, so a request whose client went away still leaves the gauge.
struct ActiveJob;

impl ActiveJob {
    fn start() -> Self {
        metrics::gauge!("executor_active_jobs").increment(1.0);
        Self
    }
}

impl Drop for ActiveJob {
    fn drop(&mut self) {
        metrics::gauge!("executor_active_jobs").decrement(1.0);
    }
}
