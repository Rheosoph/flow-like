use super::*;
use crate::routes::images::providers::{Provider, tests::rate};

fn params(value: Value) -> HashMap<String, Value> {
    serde_json::from_value(value).unwrap()
}

fn flavor(value: Value) -> Result<Flavor, ApiError> {
    Flavor::from_params(Some(&params(value)))
}

fn mai() -> Flavor {
    Flavor::Mai {
        max_pixels: MAI_DEFAULT_MAX_PIXELS,
    }
}

fn bfl() -> Flavor {
    Flavor::Bfl {
        route: "flux-2-pro".into(),
        max_pixels: MAX_PIXELS,
    }
}

fn request() -> HostedImageRequest {
    serde_json::from_value(json!({"model":"catalog-bit","prompt":"a red cube"})).unwrap()
}

fn sized(size: &str) -> HostedImageRequest {
    HostedImageRequest {
        size: Some(size.into()),
        ..request()
    }
}

fn pricing(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

#[test]
fn flavors_own_their_parameters_and_reject_credentials() {
    assert_eq!(
        flavor(json!({"flavor":"openai","tier":"PRO"})).unwrap(),
        Flavor::OpenAi
    );
    assert_eq!(flavor(json!({"flavor":"mai"})).unwrap(), mai());
    assert_eq!(
        flavor(json!({"flavor":"mai","max_pixels":2_359_296})).unwrap(),
        Flavor::Mai {
            max_pixels: 2_359_296
        }
    );
    assert_eq!(
        flavor(json!({"flavor":"bfl","route":"flux-2-pro"})).unwrap(),
        bfl()
    );
    for invalid in [
        json!({}),
        json!({"flavor":"dall-e"}),
        json!({"flavor":"openai","max_pixels":1_048_576}),
        json!({"flavor":"openai","route":"flux-2-pro"}),
        json!({"flavor":"mai","route":"flux-2-pro"}),
        json!({"flavor":"mai","max_pixels":1024}),
        json!({"flavor":"mai","max_pixels":8_000_000}),
        json!({"flavor":"mai","max_pixels":"1048576"}),
        json!({"flavor":"bfl"}),
        json!({"flavor":"bfl","route":"../openai/v1/images"}),
        json!({"flavor":"bfl","route":"flux-2-pro?api-version=x"}),
        json!({"flavor":"bfl","route":"FLUX-2-pro"}),
        json!({"flavor":"bfl","route":"-flux"}),
        json!({"flavor":"bfl","route":"flux..pro"}),
        json!({"flavor":"openai","endpoint":"https://other.invalid"}),
        json!({"flavor":"openai","api_key":"injected"}),
        json!({"flavor":"bfl","route":"flux-2-pro","headers":{}}),
    ] {
        assert!(flavor(invalid.clone()).is_err(), "{invalid}");
    }
    assert!(Flavor::from_params(None).is_err());
}

#[test]
fn any_configured_api_path_resolves_to_the_resource_root() {
    for endpoint in [
        "https://res.services.ai.azure.com",
        "https://res.services.ai.azure.com/",
        "https://res.services.ai.azure.com/openai/v1",
        "https://res.services.ai.azure.com/openai/v1/chat/completions",
        "https://res.services.ai.azure.com/openai/v1/responses/",
        "https://res.services.ai.azure.com/providers/microsoft/v1/systemone",
        "https://res.services.ai.azure.com/mai/v1/images/generations",
        "https://res.services.ai.azure.com/openai",
    ] {
        assert_eq!(
            url(endpoint, &Flavor::OpenAi).unwrap(),
            "https://res.services.ai.azure.com/openai/v1/images/generations",
            "{endpoint}"
        );
        assert_eq!(
            url(endpoint, &mai()).unwrap(),
            "https://res.services.ai.azure.com/mai/v1/images/generations"
        );
        assert_eq!(
            url(endpoint, &bfl()).unwrap(),
            "https://res.services.ai.azure.com/providers/blackforestlabs/v1/flux-2-pro?api-version=preview"
        );
    }
    for invalid in [
        "http://res.services.ai.azure.com",
        "https://user:secret@res.services.ai.azure.com",
        "https://res.services.ai.azure.com/?api-key=secret",
        "https://res.services.ai.azure.com/#fragment",
        "res.services.ai.azure.com",
    ] {
        let error = url(invalid, &Flavor::OpenAi).err().unwrap();
        assert!(!error.to_string().contains("secret"), "{invalid}");
    }
}

#[test]
fn openai_flavor_sends_fixed_sizes_and_token_options() {
    let mut input = request();
    input.aspect_ratio = Some("3:2".into());
    input.quality = Some("low".into());
    input.output_format = Some("jpeg".into());
    assert_eq!(
        wire_body(&Flavor::OpenAi, "gpt-image-1.5", &input).unwrap(),
        json!({"model":"gpt-image-1.5","prompt":"a red cube","size":"1536x1024","n":1,
            "quality":"low","output_format":"jpeg"})
    );
    assert_eq!(
        wire_body(&Flavor::OpenAi, "gpt-image-1.5", &request()).unwrap()["size"],
        "1024x1024"
    );
    let mut transparent = request();
    transparent.background = Some("transparent".into());
    assert_eq!(
        wire_body(&Flavor::OpenAi, "gpt-image-1.5", &transparent).unwrap()["background"],
        "transparent"
    );
    transparent.output_format = Some("jpeg".into());
    let mut seeded = request();
    seeded.seed = Some(4);
    let mut negative = request();
    negative.negative_prompt = Some("blur".into());
    let mut wide = request();
    wide.aspect_ratio = Some("16:9".into());
    for invalid in [transparent, seeded, negative, wide, sized("1024x768")] {
        assert!(wire_body(&Flavor::OpenAi, "gpt-image-1.5", &invalid).is_err());
    }
}

#[test]
fn mai_flavor_sends_bounded_dimensions_only() {
    let mut wide = request();
    wide.aspect_ratio = Some("16:9".into());
    assert_eq!(
        wire_body(&mai(), "MAI-Image-2.6-Flash", &wide).unwrap(),
        json!({"model":"MAI-Image-2.6-Flash","prompt":"a red cube","width":1344,"height":768})
    );
    let large = sized("1536x1024");
    assert!(wire_body(&mai(), "MAI-Image-2.6", &large).is_err());
    let roomy = Flavor::Mai {
        max_pixels: 2_359_296,
    };
    assert_eq!(
        wire_body(&roomy, "MAI-Image-2.6", &large).unwrap()["width"],
        1536
    );
    let mut png = request();
    png.output_format = Some("png".into());
    png.quality = Some("auto".into());
    assert!(wire_body(&mai(), "MAI-Image-2.6", &png).is_ok());
    let mut jpeg = request();
    jpeg.output_format = Some("jpeg".into());
    let mut quality = request();
    quality.quality = Some("high".into());
    let mut seeded = request();
    seeded.seed = Some(1);
    for invalid in [sized("512x512"), jpeg, quality, seeded] {
        assert!(wire_body(&mai(), "MAI-Image-2.6", &invalid).is_err());
    }
}

#[test]
fn bfl_flavor_sends_seed_format_and_sixteen_pixel_dimensions() {
    let mut input = sized("2048x2048");
    input.seed = Some(7);
    input.output_format = Some("png".into());
    assert_eq!(
        wire_body(&bfl(), "FLUX.2-pro", &input).unwrap(),
        json!({"model":"FLUX.2-pro","prompt":"a red cube","width":2048,"height":2048,
            "output_format":"png","seed":7})
    );
    let mut webp = request();
    webp.output_format = Some("webp".into());
    let mut quality = request();
    quality.quality = Some("high".into());
    let capped = Flavor::Bfl {
        route: "flux-2-pro".into(),
        max_pixels: MEGAPIXEL as u32,
    };
    for invalid in [sized("1000x1000"), webp, quality] {
        assert!(wire_body(&bfl(), "FLUX.2-pro", &invalid).is_err());
    }
    assert!(wire_body(&capped, "FLUX.2-pro", &sized("2048x1024")).is_err());
}

#[test]
fn usage_keeps_numeric_counters_and_drops_echoed_text() {
    let openai = json!({"usage":{"input_tokens":21,"output_tokens":387,"total_tokens":408,
        "input_tokens_details":{"image_tokens":0,"text_tokens":21},
        "output_tokens_details":{"image_tokens":272,"text_tokens":115},"prompt":"private"}});
    assert_eq!(
        usage(&Flavor::OpenAi, &openai),
        Some(
            json!({"input_tokens":21,"output_tokens":387,"total_tokens":408,
            "input_text_tokens":21,"input_image_tokens":0,"output_text_tokens":115,
            "output_image_tokens":272})
        )
    );
    let mai_response = json!({"usage":{"num_output_tokens":1024,"num_input_text_tokens":14,
        "num_input_image_tokens":0,"num_web_calls":0,"model":"private"}});
    assert_eq!(
        usage(&mai(), &mai_response),
        Some(
            json!({"num_input_text_tokens":14,"num_input_image_tokens":0,
            "num_output_tokens":1024,"num_web_calls":0})
        )
    );
    let bfl_response = json!({"request_meta":{"cost":3.0,"input_mp":0.0,"output_mp":1.0,
        "total_pixels":1_048_576,"prompt":"private"}});
    assert_eq!(
        usage(&bfl(), &bfl_response),
        Some(
            json!({"input_mp":0.0,"output_mp":1.0,"total_pixels":1_048_576,
            "reported_credits":3.0})
        )
    );
    assert_eq!(usage(&bfl(), &openai), None);
}

#[test]
fn token_flavors_settle_reported_tokens_at_the_catalog_tariff() {
    let tariff = tariff(
        &Flavor::OpenAi,
        &pricing(json!({"input_micro_usd_per_million_tokens":5_000_000,
            "output_micro_usd_per_million_tokens":32_000_000})),
        None,
    )
    .unwrap();
    assert_eq!(tariff.request_micro_usd, 0);
    let openai_rate = rate(
        tariff.input_micro_usd_per_million_tokens,
        tariff.output_micro_usd_per_million_tokens,
        0,
    );
    let reported = json!({"input_tokens":21,"output_tokens":387});
    let charged = charge(&Flavor::OpenAi, Some(&reported), &openai_rate, &request());
    assert_eq!(charged.cost, Some(12_489));
    assert_eq!((charged.input_tokens, charged.output_tokens), (21, 387));
    assert_eq!(charged.source, "catalog_token_tariff");
    let estimated = charge(&Flavor::OpenAi, None, &openai_rate, &request());
    assert_eq!(estimated.source, "catalog_token_estimate");
    assert_eq!(
        estimated.output_tokens,
        4_160 + OPENAI_TEXT_OUTPUT_ALLOWANCE
    );

    let flash_rate = rate(1_750_000, 19_000_000, 0);
    let reported = json!({"num_input_text_tokens":14,"num_input_image_tokens":0,
        "num_output_tokens":1024});
    assert_eq!(
        charge(&mai(), Some(&reported), &flash_rate, &request()).cost,
        Some(19_481)
    );
    assert_eq!(estimated_tokens(&mai(), &request()).unwrap().1, 1024);
    let mut low = request();
    low.quality = Some("low".into());
    assert_eq!(
        estimated_tokens(&Flavor::OpenAi, &low).unwrap(),
        (21, 272 + OPENAI_TEXT_OUTPUT_ALLOWANCE)
    );
}

#[test]
fn bfl_bills_the_first_and_each_started_further_megapixel() {
    let prices =
        pricing(json!({"request_micro_usd":30_000,"additional_megapixel_micro_usd":15_000}));
    let fee = |request: Option<&HostedImageRequest>| {
        tariff(&bfl(), &prices, request).unwrap().request_micro_usd
    };
    assert_eq!(fee(None), 30_000);
    assert_eq!(fee(Some(&request())), 30_000);
    assert_eq!(fee(Some(&sized("1056x1024"))), 45_000);
    assert_eq!(fee(Some(&sized("2048x1024"))), 45_000);
    assert_eq!(fee(Some(&sized("2048x2048"))), 75_000);
    let charged = charge(&bfl(), None, &rate(0, 0, 45_000), &request());
    assert_eq!(charged.cost, Some(45_000));
    assert_eq!(charged.source, "catalog_image_tariff");
    assert_eq!(estimated_tokens(&bfl(), &request()).unwrap(), (0, 0));
}

#[test]
fn pricing_must_match_the_flavor_unit() {
    let tokens = json!({"input_micro_usd_per_million_tokens":5_000_000,
        "output_micro_usd_per_million_tokens":38_000_000});
    let megapixels = json!({"request_micro_usd":30_000,"additional_megapixel_micro_usd":15_000});
    assert!(tariff(&mai(), &pricing(tokens.clone()), None).is_ok());
    assert!(tariff(&bfl(), &pricing(megapixels.clone()), None).is_ok());
    for (flavor, value) in [
        (mai(), megapixels.clone()),
        (Flavor::OpenAi, megapixels),
        (bfl(), tokens.clone()),
        (
            mai(),
            json!({"input_micro_usd_per_million_tokens":5_000_000}),
        ),
        (
            mai(),
            json!({"input_micro_usd_per_million_tokens":-1,
            "output_micro_usd_per_million_tokens":1}),
        ),
        (
            Flavor::OpenAi,
            json!({"input_micro_usd_per_million_tokens":1,
            "output_micro_usd_per_million_tokens":1,"request_micro_usd":1}),
        ),
        (bfl(), json!({"request_micro_usd":30_000})),
        (
            bfl(),
            json!({"request_micro_usd":0.03,"additional_megapixel_micro_usd":15_000}),
        ),
    ] {
        assert!(
            tariff(&flavor, &pricing(value.clone()), None).is_err(),
            "{value}"
        );
    }
}

#[tokio::test]
async fn azure_transport_sends_the_resource_key_as_api_key_only() {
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
        let body = serde_json::to_string(&json!({"created":1,
            "data":[{"b64_json":flow_like_types::base64::Engine::encode(
                &flow_like_types::base64::engine::general_purpose::STANDARD,
                b"\x89PNG\r\n\x1a\nfixture")}],
            "usage":{"num_output_tokens":1024,"num_input_text_tokens":14,"num_input_image_tokens":0}}))
        .unwrap();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\napim-request-id: 4f1c-req\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        received
    });
    let mut started = false;
    let result = super::super::call(
        super::super::Connection {
            url: format!("http://{address}/mai/v1/images/generations"),
            key: "resource-key".into(),
            capabilities: None,
        },
        &Provider::Azure(mai()),
        "MAI-Image-2.6-Flash",
        &request(),
        2000,
        &mut started,
    )
    .await
    .unwrap();
    assert!(started);
    assert_eq!(result.image.mime_type, "image/png");
    assert_eq!(result.request_id.as_deref(), Some("4f1c-req"));
    assert_eq!(result.usage.unwrap()["num_output_tokens"], 1024);
    let received = String::from_utf8(server.await.unwrap()).unwrap();
    let lower = received.to_ascii_lowercase();
    assert!(received.starts_with("POST /mai/v1/images/generations HTTP/1.1"));
    assert!(lower.contains("api-key: resource-key\r\n"));
    assert!(!lower.contains("authorization:"));
    let body: Value = serde_json::from_str(received.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(
        body,
        json!({"model":"MAI-Image-2.6-Flash","prompt":"a red cube","width":1024,"height":1024})
    );
}
