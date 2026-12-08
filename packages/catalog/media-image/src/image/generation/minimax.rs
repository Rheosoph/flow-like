use super::*;
use std::time::Duration;

pub(super) async fn generate(
    environment: ExecutionEnvironment,
    provider: &ModelProvider,
    request: &ImageGenerationRequest,
) -> flow_like_types::Result<Vec<GeneratedImage>> {
    if request.negative_prompt.is_some()
        || request.seed.is_some()
        || request.quality.is_some()
        || request.background.is_some()
        || !request.provider_options.is_empty()
    {
        bail!("MiniMax H3 supports prompt, count, size, aspect ratio and output format");
    }
    let endpoint = get_required_param(provider, "endpoint")?;
    let api_key = get_required_param(provider, "api_key")?;
    let mut body = json!({
        "model": provider.model_id.as_deref().ok_or_else(|| anyhow!("MiniMax H3 needs a model ID"))?,
        "prompt": request.prompt,
        "n": request.count,
        "output_format": request.output_format,
        // Inline PNG batches can exceed the API's total output area limit.
        "response_format": if request.count == 1 { "b64_json" } else { "url" },
    });
    if let Some(size) = request.size.as_deref().filter(|size| *size != "auto") {
        body["size"] = json!(size);
    } else if let Some(ratio) = &request.aspect_ratio {
        body["aspect_ratio"] = json!(ratio);
    }
    // The API can finish and charge for a generation after a disconnect.
    let client = GuardedHttpClient::configured_without_redirects(environment, |builder| {
        builder
            .timeout(Duration::from_secs(630))
            .retry(reqwest::retry::never())
    })?;
    let url = format!("{}/images/generations", endpoint.trim_end_matches('/'));
    let response = client
        .post(&url)?
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .await?;
    let value = read_error_response(response).await?;
    let data = value["data"]
        .as_array()
        .ok_or_else(|| anyhow!("MiniMax H3 response is missing data[]"))?;
    if data.len() != request.count as usize {
        bail!(
            "MiniMax H3 returned {} results for {} requested images",
            data.len(),
            request.count
        );
    }

    let mut failures = Vec::new();
    let mut images = Vec::new();
    for (index, item) in data.iter().enumerate() {
        if let Some(error) = item.get("error").filter(|value| !value.is_null()) {
            failures
                .push(json!({"index": index, "code": error["code"], "message": error["message"]}));
            continue;
        }
        let metadata = json!({
            "index": index, "request_id": value["request_id"], "size": item["size"],
            "revised_prompt": item["revised_prompt"],
        });
        let bytes = if let Some(encoded) = item["b64_json"].as_str() {
            if encoded.len() > capped::MAX_IMAGE_BYTES.div_ceil(3) * 4 {
                bail!("MiniMax H3 inline image exceeds the size limit");
            }
            STANDARD
                .decode(encoded)
                .map_err(|error| anyhow!("Invalid MiniMax H3 image data: {error}"))?
        } else if let Some(url) = item["url"].as_str() {
            download_generated_url(&client, url, Value::Null)
                .await?
                .bytes
        } else {
            bail!("MiniMax H3 image {} has no image data", index + 1);
        };
        let mime = match flow_like_types::image::guess_format(&bytes) {
            Ok(flow_like_types::image::ImageFormat::Png) => "image/png",
            Ok(flow_like_types::image::ImageFormat::Jpeg) => "image/jpeg",
            Ok(flow_like_types::image::ImageFormat::WebP) => "image/webp",
            _ => bail!("MiniMax H3 returned an unsupported image format"),
        };
        images.push(GeneratedImage {
            bytes,
            mime_type: Some(mime.into()),
            provider_metadata: metadata,
        });
        capped::ensure_within_caps(images.iter().map(|image| image.bytes.len()))?;
    }
    if images.is_empty() {
        bail!(
            "MiniMax H3 returned no successful images: {}",
            Value::Array(failures)
        );
    }
    if !failures.is_empty() {
        for image in &mut images {
            image.provider_metadata["failed_images"] = json!(failures);
        }
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::super::{
        openrouter_tests::serve,
        service::{ImageRequest, bit_provider, generate as run},
    };
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn generate_at(
        endpoint: String,
        count: u32,
    ) -> flow_like_types::Result<Vec<service::AiImage>> {
        let bit = Bit {
            bit_type: BitTypes::ImageGeneration,
            parameters: json!({"provider": {
                "provider_name": MINIMAX_PROVIDER, "model_id": "MiniMax-H3-Image-Highspeed",
                "params": {"endpoint": endpoint, "api_key": "test"}
            }}),
            ..Default::default()
        };
        let request = ImageRequest {
            prompt: "A lighthouse".into(),
            count,
            size: Some("1536x1024".into()),
            ..Default::default()
        };
        run(
            ExecutionEnvironment::Local,
            &bit,
            &bit_provider(&bit)?,
            &request,
            None,
        )
        .await
    }

    #[tokio::test]
    async fn generates_one_inline_image_through_the_image_service() {
        let bytes = b"\x89PNG\r\n\x1a\n";
        let (endpoint, server) = serve(vec![(200, json!({
            "data": [{"b64_json": STANDARD.encode(bytes), "size": "1536x1024", "revised_prompt": "A lighthouse at dusk"}],
            "request_id": "test-id", "output_format": "png", "usage": {"generated_images": 1}
        }))]).await;
        let images = generate_at(endpoint, 1).await.unwrap();
        assert_eq!(images[0].bytes, bytes);
        assert_eq!(images[0].mime, "image/png");
        assert_eq!(
            images[0].metadata["provider_metadata"]["request_id"],
            "test-id"
        );
        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, "POST /api/v1/images/generations HTTP/1.1");
        assert_eq!(
            requests[0].1,
            json!({
                "model": "MiniMax-H3-Image-Highspeed", "prompt": "A lighthouse", "size": "1536x1024",
                "n": 1, "output_format": "png", "response_format": "b64_json",
            })
        );
    }

    #[tokio::test]
    async fn keeps_the_successful_download_and_partial_failure() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/image", listener.local_addr().unwrap());
        let download = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            assert!(request.starts_with("get /image "));
            assert!(!request.contains("authorization:"));
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n\x89PNG\r\n\x1a\n").await.unwrap();
        });
        let (endpoint, server) = serve(vec![(
            200,
            json!({
                "data": [{"url": url}, {"error": {"code": "1027", "message": "image withheld"}}],
                "request_id": "test-id"
            }),
        )])
        .await;
        let images = generate_at(endpoint, 2).await.unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(
            images[0].metadata["provider_metadata"]["failed_images"][0]["code"],
            "1027"
        );
        assert_eq!(server.await.unwrap()[0].1["response_format"], "url");
        download.await.unwrap();
    }

    #[tokio::test]
    async fn reports_a_failed_generation_without_retrying() {
        let (endpoint, server) = serve(vec![(422, json!({"type": "error", "error": {
            "type": "unprocessable_entity_error", "message": "input failed safety check", "http_code": "422"
        }}))]).await;
        let error = generate_at(endpoint, 1).await.unwrap_err().to_string();
        assert!(error.contains("422") && error.contains("input failed safety check"));
        assert_eq!(server.await.unwrap().len(), 1);
    }
}
