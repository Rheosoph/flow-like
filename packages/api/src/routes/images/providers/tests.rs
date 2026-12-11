use super::*;

fn request() -> HostedImageRequest {
    serde_json::from_value(json!({"model":"catalog-bit","prompt":"a mountain"})).unwrap()
}

fn capabilities_for(model: &str) -> ImageCapabilities {
    ImageCapabilities::from_endpoints(&json!({"id": model, "endpoints": [{
        "provider_tag": "test-provider", "supported_parameters": {
            "aspect_ratio": {"type":"enum", "values":["1:1", "3:2", "2:3"]},
            "resolution": {"type":"enum", "values":["1K", "2K"]},
            "n": {"type":"range", "min":1, "max":1}
        }
    }]}))
    .unwrap()
}

#[test]
fn openrouter_wire_locks_model_count_and_streaming() {
    let body = wire_body(&Provider::OpenRouter, "google/test-image", &request()).unwrap();
    assert_eq!(body["model"], "google/test-image");
    assert_eq!(body["n"], 1);
    assert_eq!(body["stream"], false);
    assert!(body.get("provider").is_none());
    assert!(body.get("input_references").is_none());
    let mut negative = request();
    negative.negative_prompt = Some("clouds".into());
    assert!(wire_body(&Provider::OpenRouter, "google/test-image", &negative).is_err());
    for field in [
        "n",
        "stream",
        "provider",
        "api_key",
        "endpoint",
        "input_references",
    ] {
        let mut payload = json!({"model":"catalog-bit","prompt":"a mountain"});
        payload[field] = json!("injected");
        assert!(
            serde_json::from_value::<HostedImageRequest>(payload).is_err(),
            "{field}"
        );
    }
}

#[test]
fn cloudflare_uses_fixed_steps_and_native_dimensions() {
    let mut payload = request();
    payload.seed = Some(12);
    assert_eq!(
        wire_body(&Provider::Cloudflare, FLUX, &payload).unwrap(),
        json!({"prompt":"a mountain","seed":12,"steps":4})
    );
    payload.size = Some("1024x1024".into());
    payload.aspect_ratio = Some("1:1".into());
    assert_eq!(
        wire_body(&Provider::Cloudflare, FLUX, &payload).unwrap(),
        json!({"prompt":"a mountain","seed":12,"steps":4})
    );
    payload.size = None;
    payload.aspect_ratio = Some("16:9".into());
    assert!(wire_body(&Provider::Cloudflare, FLUX, &payload).is_err());
    let body = wire_body(&Provider::Cloudflare, SDXL, &payload).unwrap();
    assert_eq!(body["width"], 1024);
    assert_eq!(body["height"], 576);
    assert_eq!(body["num_steps"], 20);
    payload.negative_prompt = Some("clouds".into());
    payload.size = Some("768x1024".into());
    payload.aspect_ratio = None;
    let body = wire_body(&Provider::Cloudflare, SDXL, &payload).unwrap();
    assert_eq!(body["negative_prompt"], "clouds");
    assert_eq!(body["width"], 768);
    payload.quality = Some("high".into());
    assert!(wire_body(&Provider::Cloudflare, SDXL, &payload).is_err());
    let mut format = request();
    format.output_format = Some("png".into());
    assert!(wire_body(&Provider::Cloudflare, FLUX, &format).is_err());
    assert!(wire_body(&Provider::Cloudflare, SDXL, &format).is_ok());
    assert!(
        wire_body(
            &Provider::Cloudflare,
            "@cf/black-forest-labs/flux-2-dev",
            &request()
        )
        .is_err()
    );
}

#[test]
fn cloudflare_account_and_model_cannot_escape_the_endpoint() {
    let account = "a".repeat(32);
    assert_eq!(
        cloudflare_url(&account, FLUX).unwrap(),
        format!("https://api.cloudflare.com/client/v4/accounts/{account}/ai/run/{FLUX}")
    );
    for invalid in [
        "https://attacker.invalid",
        "account/../other",
        "a?token=secret",
    ] {
        assert!(cloudflare_url(invalid, FLUX).is_err());
        assert!(cloudflare_url(&account, invalid).is_err());
    }
}

#[test]
fn binary_and_base64_responses_report_the_actual_image_format() {
    let png = b"\x89PNG\r\n\x1a\nfixture";
    let image = parse_response(&Provider::Cloudflare, "image/png", png).unwrap();
    assert_eq!(image.image.mime_type, "image/png");
    let jpeg = b"\xff\xd8\xfffixture";
    let bytes =
        serde_json::to_vec(&json!({"success":true,"result":{"image":STANDARD.encode(jpeg)}}))
            .unwrap();
    let image = parse_response(&Provider::Cloudflare, "application/json", &bytes).unwrap();
    assert_eq!(image.image.mime_type, "image/jpeg");
    let bytes = serde_json::to_vec(
        &json!({"data":[{"b64_json":STANDARD.encode(png),"media_type":"image/jpeg"}],
        "usage":{"cost":0.01}}),
    )
    .unwrap();
    let image = parse_response(&Provider::OpenRouter, "application/json", &bytes).unwrap();
    assert_eq!(image.image.mime_type, "image/png");
    assert_eq!(image.usage.unwrap()["cost"], 0.01);
}

#[test]
fn responses_require_one_inline_raster_image_and_never_fetch_urls() {
    for value in [
        json!({"data":[{"url":"https://private.invalid/image"}]}),
        json!({"data":[]}),
        json!({"data":[{},{}]}),
        json!({"data":[{"b64_json":"not base64"}]}),
        json!({"data":[{"b64_json":STANDARD.encode(b"<svg onload='alert(1)'/>")}]}),
        json!({"error":{"message":"secret provider error"}}),
    ] {
        let error = parse_response(
            &Provider::OpenRouter,
            "application/json",
            &serde_json::to_vec(&value).unwrap(),
        )
        .err()
        .unwrap();
        assert!(!error.to_string().contains("secret provider error"));
    }
    assert!(image_data(&vec![0; MAX_IMAGE_BYTES + 1]).is_err());
}

pub(super) fn rate(input: i64, output: i64, request: i64) -> HostedRateSnapshot {
    serde_json::from_value(json!({
        "version": "test-rate",
        "input_micro_usd_per_million_tokens": input,
        "output_micro_usd_per_million_tokens": output,
        "request_micro_usd": request,
        "context_tokens": 1,
    }))
    .unwrap()
}

#[test]
fn settlement_uses_reported_cost_without_adding_the_reserved_maximum() {
    let charged = |provider: &Provider, usage: Option<&Value>| {
        charge(provider, usage, &rate(0, 0, 5_000), &request()).cost
    };
    assert_eq!(
        charged(&Provider::OpenRouter, Some(&json!({"cost":0.0123451}))),
        Some(12_346)
    );
    assert_eq!(
        charged(&Provider::OpenRouter, Some(&json!({"cost":0}))),
        Some(0)
    );
    for usage in [
        None,
        Some(json!({})),
        Some(json!({"cost":null})),
        Some(json!({"cost":-1})),
        Some(json!({"cost":"0.01"})),
        Some(json!({"cost":1e100})),
    ] {
        assert_eq!(charged(&Provider::OpenRouter, usage.as_ref()), None);
    }
    assert_eq!(charged(&Provider::Cloudflare, None), Some(5_000));
}

#[test]
fn accounting_metadata_drops_echoed_prompts_and_arbitrary_provider_fields() {
    assert_eq!(
        sanitized_usage(Some(&json!({"cost":0.1,"prompt_tokens":12,
        "prompt":"private prompt", "images":["bytes"],"provider_debug":{"api_key":"secret"}}))),
        Some(json!({"cost":0.1,"prompt_tokens":12}))
    );
    assert_eq!(
        sanitized_usage(Some(&json!({"cost":"secret echoed text"}))),
        Some(json!({}))
    );
}

#[tokio::test]
async fn openrouter_transport_sends_one_bounded_request_and_normalizes_the_response() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        loop {
            let mut buffer = [0; 4096];
            let length = socket.read(&mut buffer).await.unwrap();
            assert!(length > 0);
            received.extend_from_slice(&buffer[..length]);
            if let Some(offset) = received.windows(4).position(|value| value == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&received[..offset]).to_ascii_lowercase();
                let body_length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                if received.len() >= offset + 4 + body_length {
                    break;
                }
            }
        }
        let body = serde_json::to_string(
            &json!({"data":[{"b64_json":STANDARD.encode(b"\x89PNG\r\n\x1a\nfixture")}],
            "usage":{"cost":0.01}}),
        )
        .unwrap();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        received
    });
    let mut started = false;
    let result = call(
        Connection {
            url: format!("http://{address}/api/v1/images"),
            key: "server-owned-key".into(),
            capabilities: Some(capabilities_for("google/image")),
        },
        &Provider::OpenRouter,
        "google/image",
        &request(),
        2000,
        &mut started,
    )
    .await
    .unwrap();
    assert_eq!(result.image.mime_type, "image/png");
    assert!(started);
    let received = String::from_utf8(server.await.unwrap()).unwrap();
    assert!(received.starts_with("POST /api/v1/images HTTP/1.1"));
    assert!(
        received
            .to_ascii_lowercase()
            .contains("authorization: bearer server-owned-key\r\n")
    );
    let body: Value = serde_json::from_str(received.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["model"], "google/image");
    assert_eq!(body["n"], 1);
    assert_eq!(body["stream"], false);
}

#[tokio::test]
async fn invalid_request_headers_do_not_mark_a_provider_request_started() {
    let mut started = false;
    let result = call(
        Connection {
            url: "http://127.0.0.1:9/images".into(),
            key: "invalid\nkey".into(),
            capabilities: Some(capabilities_for("google/image")),
        },
        &Provider::OpenRouter,
        "google/image",
        &request(),
        100,
        &mut started,
    )
    .await;
    assert!(result.is_err());
    assert!(!started);
}

#[tokio::test]
async fn image_credentials_are_never_forwarded_on_redirect() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 4096];
        assert!(socket.read(&mut buffer).await.unwrap() > 0);
        let response = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{address}/credential-leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        drop(socket);
        assert!(
            tokio::time::timeout(Duration::from_millis(150), listener.accept())
                .await
                .is_err()
        );
    });
    let mut started = false;
    let result = call(
        Connection {
            url: format!("http://{address}/images"),
            key: "server-owned-key".into(),
            capabilities: Some(capabilities_for("google/image")),
        },
        &Provider::OpenRouter,
        "google/image",
        &request(),
        2000,
        &mut started,
    )
    .await;
    assert!(result.is_err());
    assert!(started);
    server.await.unwrap();
}

#[test]
fn advertised_capabilities_adapt_pixel_sizes_before_generation() {
    let connection = Connection {
        url: "https://openrouter.ai/api/v1/images".into(),
        key: "private".into(),
        capabilities: Some(capabilities_for("qwen/qwen-image-3")),
    };
    let mut input = request();
    input.size = Some("1536x1024".into());
    let body = prepared_body(
        &connection,
        &Provider::OpenRouter,
        "qwen/qwen-image-3",
        &input,
    )
    .unwrap();
    assert_eq!(body["aspect_ratio"], "3:2");
    assert!(body.get("size").is_none());
    assert!(matches!(body["resolution"].as_str(), Some("1K" | "2K")));
    assert_eq!(body["n"], 1);
    assert_eq!(body["model"], "qwen/qwen-image-3");
}

#[tokio::test]
async fn unsupported_options_fail_before_a_generation_is_dispatched() {
    let mut input = request();
    input.background = Some("transparent".into());
    let mut started = false;
    let error = call(
        Connection {
            url: "http://127.0.0.1:9/images".into(),
            key: "private".into(),
            capabilities: Some(capabilities_for("qwen/qwen-image-3")),
        },
        &Provider::OpenRouter,
        "qwen/qwen-image-3",
        &input,
        100,
        &mut started,
    )
    .await
    .err()
    .unwrap();
    assert!(!started);
    assert_eq!(error.status(), axum::http::StatusCode::BAD_REQUEST);
    assert_eq!(error.public_code(), "IMAGE_OPTIONS_UNSUPPORTED");
}

#[tokio::test]
async fn provider_failures_keep_safe_status_and_category_without_retrying() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    for (upstream, expected, code) in [
        (400, 400, "IMAGE_PROVIDER_INVALID_REQUEST"),
        (401, 503, "IMAGE_PROVIDER_ACCESS_DENIED"),
        (402, 503, "IMAGE_PROVIDER_QUOTA_EXCEEDED"),
        (404, 400, "IMAGE_MODEL_UNAVAILABLE"),
        (429, 429, "IMAGE_PROVIDER_RATE_LIMITED"),
        (502, 502, "IMAGE_PROVIDER_FAILED"),
        (504, 504, "IMAGE_PROVIDER_TIMEOUT"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut received = [0; 4096];
            assert!(socket.read(&mut received).await.unwrap() > 0);
            let body = r#"{"error":{"message":"private prompt and credential"}}"#;
            socket.write_all(format!(
                "HTTP/1.1 {upstream} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
            ).as_bytes()).await.unwrap();
            drop(socket);
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err()
            );
        });
        let mut started = false;
        let error = call(
            Connection {
                url: format!("http://{address}/images"),
                key: "private".into(),
                capabilities: Some(capabilities_for("qwen/qwen-image-3")),
            },
            &Provider::OpenRouter,
            "qwen/qwen-image-3",
            &request(),
            2000,
            &mut started,
        )
        .await
        .err()
        .unwrap();
        assert!(started);
        assert_eq!(error.status().as_u16(), expected);
        assert_eq!(error.public_code(), code);
        let message = error.public_message().unwrap();
        assert!(message.contains(&format!("upstream HTTP {upstream}")));
        assert!(!message.contains("private"));
        server.await.unwrap();
    }
}

#[tokio::test]
async fn a_provider_timeout_has_a_distinct_error_and_no_request_details() {
    use tokio::{io::AsyncReadExt, net::TcpListener};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 4096];
        assert!(socket.read(&mut buffer).await.unwrap() > 0);
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    let mut started = false;
    let error = call(
        Connection {
            url: format!("http://{address}/images?private-token"),
            key: "private-key".into(),
            capabilities: Some(capabilities_for("qwen/qwen-image-3")),
        },
        &Provider::OpenRouter,
        "qwen/qwen-image-3",
        &request(),
        50,
        &mut started,
    )
    .await
    .err()
    .unwrap();
    assert!(started);
    assert_eq!(error.status(), axum::http::StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(error.public_code(), "IMAGE_PROVIDER_TIMEOUT");
    assert!(!error.public_message().unwrap().contains("private"));
    server.await.unwrap();
}
