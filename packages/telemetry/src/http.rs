//! Request metrics with the names and labels the Kubernetes chart's dashboards
//! and alert rules query. `handler` is the matched route template and `method`
//! is one of the standard methods or `other`, so requests for unknown paths or
//! with invented methods cannot grow the label set.

use axum::{
    body::Body,
    extract::MatchedPath,
    http::{Method, Request},
    middleware::Next,
    response::Response,
};
use std::time::Instant;

pub const REQUESTS: &str = "http_requests_total";
pub const DURATION: &str = "http_request_duration_seconds";
pub const DURATION_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

pub fn describe() {
    metrics::describe_counter!(REQUESTS, "Total number of HTTP requests");
    metrics::describe_histogram!(
        DURATION,
        metrics::Unit::Seconds,
        "HTTP request duration in seconds"
    );
}

/// Records every request that reaches the router it layers, except the probe
/// routes under `/health`, which would otherwise dominate quiet services.
/// Routes added after the layer stay uncounted too.
pub async fn track(request: Request<Body>, next: Next) -> Response {
    let handler = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", MatchedPath::as_str)
        .to_owned();
    if handler == "/health" || handler.starts_with("/health/") {
        return next.run(request).await;
    }
    let method = method_label(request.method());
    let started = Instant::now();
    let response = next.run(request).await;
    metrics::counter!(
        REQUESTS,
        "method" => method,
        "handler" => handler.clone(),
        "status_code" => response.status().as_str().to_owned()
    )
    .increment(1);
    metrics::histogram!(DURATION, "method" => method, "handler" => handler)
        .record(started.elapsed().as_secs_f64());
    response
}

fn method_label(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::HEAD => "HEAD",
        Method::OPTIONS => "OPTIONS",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::StatusCode, middleware::from_fn, routing::get};
    use metrics_exporter_prometheus::{Matcher, PrometheusBuilder};
    use tower::ServiceExt;

    async fn send(router: &Router, method: &str, uri: &str) -> StatusCode {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        router.clone().oneshot(request).await.unwrap().status()
    }

    #[test]
    fn labels_follow_the_route_template_and_stay_bounded() {
        let recorder = PrometheusBuilder::new()
            .set_buckets_for_metric(Matcher::Full(DURATION.to_string()), DURATION_BUCKETS)
            .unwrap()
            .build_recorder();
        let handle = recorder.handle();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        metrics::with_local_recorder(&recorder, || {
            runtime.block_on(async {
                let router = Router::new()
                    .route("/items/{id}", get(|| async { StatusCode::NO_CONTENT }))
                    .route("/health", get(|| async { "ok" }))
                    .route("/health/ready", get(|| async { "ok" }))
                    .layer(from_fn(track))
                    .route("/ready", get(|| async { "ok" }));
                assert_eq!(
                    send(&router, "GET", "/items/1").await,
                    StatusCode::NO_CONTENT
                );
                assert_eq!(
                    send(&router, "GET", "/items/2").await,
                    StatusCode::NO_CONTENT
                );
                send(&router, "BREW", "/items/3").await;
                send(&router, "GET", "/no/such/path").await;
                for probe in ["/health", "/health/ready", "/ready"] {
                    assert_eq!(send(&router, "GET", probe).await, StatusCode::OK);
                }
            })
        });
        let rendered = handle.render();
        assert!(rendered.contains(
            r#"http_requests_total{method="GET",handler="/items/{id}",status_code="204"} 2"#
        ));
        assert!(rendered.contains(r#"method="other",handler="/items/{id}""#));
        assert!(rendered.contains(r#"handler="unmatched""#));
        assert!(!rendered.contains("/items/1") && !rendered.contains("/no/such/path"));
        assert!(!rendered.contains("/health") && !rendered.contains("/ready"));
        assert!(rendered.contains(
            r#"http_request_duration_seconds_bucket{method="GET",handler="/items/{id}",le="0.005"}"#
        ));
    }
}
