//! Hosted typed decisions with the same catalog authority and metering as chat.

use super::relay::{HostedProvider, PrepareUpstreamBody, relay_instance_request, relay_request};
use crate::{error::ApiError, middleware::jwt::AppUser, state::AppState};
use axum::{Extension, Json, extract::State, http::HeaderMap, response::Response};
use flow_like::flow_like_model_provider::{provider::ModelApiSurface, systemone::SystemOneRequest};
use serde_json::Value;

pub(crate) fn validate_payload(payload: &Value) -> Result<SystemOneRequest, ApiError> {
    let mut request = payload.clone();
    let object = request
        .as_object_mut()
        .ok_or_else(|| ApiError::bad_request("Expected a System One request object"))?;
    let model = object
        .remove("model")
        .ok_or_else(|| ApiError::bad_request("Missing model Bit ID"))?;
    if model.as_str().is_none_or(|model| model.trim().is_empty()) {
        return Err(ApiError::bad_request("Model Bit ID must not be empty"));
    }
    let request: SystemOneRequest = serde_json::from_value(request)
        .map_err(|error| ApiError::bad_request(format!("Invalid System One request: {error}")))?;
    request
        .validate()
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(request)
}

pub(super) fn azure_wire_body(payload: &Value, model: &str) -> Result<Value, ApiError> {
    let mut request = validate_payload(payload)?;
    let mut assets = serde_json::Map::new();
    let parts = match &mut request.state {
        Value::Object(state) => state.get_mut("messages").and_then(Value::as_array_mut),
        Value::Array(parts) => Some(parts),
        _ => None,
    };
    if let Some(parts) = parts {
        for part in parts {
            azure_image_part(part, &mut assets)?;
            if let Some(content) = part.get_mut("content").and_then(Value::as_array_mut) {
                for part in content {
                    azure_image_part(part, &mut assets)?;
                }
            }
        }
    }
    let references: Vec<_> = request
        .images
        .iter()
        .map(|image| azure_image_asset(image, &mut assets))
        .collect::<Result<_, _>>()?;
    if !references.is_empty() {
        request.state = match request.state {
            Value::String(text) => Value::String(format!("{text}\n{}", references.join("\n"))),
            state => serde_json::json!({"state": state, "images": references}),
        };
    }
    request.images.clear();
    let mut body = serde_json::to_value(request)?;
    body["model"] = Value::String(model.to_owned());
    if !assets.is_empty() {
        body["assets"] = Value::Object(assets);
    }
    Ok(body)
}

fn azure_image_part(
    part: &mut Value,
    assets: &mut serde_json::Map<String, Value>,
) -> Result<(), ApiError> {
    if part.get("type").and_then(Value::as_str) != Some("image_url") {
        return Ok(());
    }
    let Some(image) = part.get("image_url") else {
        return Ok(());
    };
    let image = image
        .get("url")
        .unwrap_or(image)
        .as_str()
        .ok_or_else(|| ApiError::bad_request("Invalid System One image URL"))?;
    let reference = azure_image_asset(image, assets)?;
    let part = part.as_object_mut().unwrap();
    part.remove("image_url");
    part.insert("type".into(), Value::String("text".into()));
    part.insert("text".into(), Value::String(reference));
    Ok(())
}

fn azure_image_asset(
    image: &str,
    assets: &mut serde_json::Map<String, Value>,
) -> Result<String, ApiError> {
    let (header, data) = image
        .split_once(',')
        .ok_or_else(|| ApiError::bad_request("System One images must be base64 data URLs"))?;
    let format = header
        .strip_prefix("data:image/")
        .and_then(|header| header.strip_suffix(";base64"))
        .filter(|format| {
            !format.is_empty() && format.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .ok_or_else(|| ApiError::bad_request("Unsupported Azure System One image format"))?;
    let name = format!("flow_like_image_{}", assets.len());
    assets.insert(
        name.clone(),
        serde_json::json!({"type":"image", "format":format, "data_base64":data}),
    );
    Ok(format!("image:{name}"))
}

pub(super) fn normalize_response(
    bytes: &[u8],
    payload: &Value,
    provider: &str,
) -> Result<flow_like_types::Bytes, ApiError> {
    use flow_like::flow_like_model_provider::systemone::SystemOneResponse;
    let mut value: Value = serde_json::from_slice(bytes)
        .map_err(|_| ApiError::internal("System One provider returned invalid JSON"))?;
    if provider == "cloudflare" {
        if value.get("success").and_then(Value::as_bool) == Some(false) {
            return Err(ApiError::internal("Cloudflare System One inference failed"));
        }
        if let Some(result) = value.get_mut("result") {
            value = result.take();
        }
    }
    let response: SystemOneResponse = serde_json::from_value(value)
        .map_err(|_| ApiError::internal("System One provider returned invalid typed answers"))?;
    response
        .validate_for(&validate_payload(payload)?)
        .map_err(|_| {
            ApiError::internal("System One provider returned mismatched or invalid decisions")
        })?;
    Ok(flow_like_types::Bytes::from(serde_json::to_vec(&response)?))
}

fn prepare_upstream_body(
    payload: &Value,
    model: &str,
    _: Option<&str>,
    _: &HostedProvider,
) -> (Value, bool) {
    let mut body = payload.clone();
    body["model"] = Value::String(model.to_owned());
    (body, false)
}

#[utoipa::path(post, path = "/systemone", tag = "models", request_body = serde_json::Value,
    description = "Evaluate typed questions with a hosted System One model Bit.",
    responses((status = 200, description = "Typed answers, probabilities, and usage")))]
#[tracing::instrument(name = "POST /systemone", skip_all)]
pub async fn invoke_systemone(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Result<Response, ApiError> {
    validate_payload(&payload)?;
    relay_request(
        state,
        user,
        headers,
        payload,
        ModelApiSurface::SystemOne,
        prepare_upstream_body as PrepareUpstreamBody,
    )
    .await
}

pub async fn invoke_instance_systemone(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Result<Response, ApiError> {
    validate_payload(&payload)?;
    relay_instance_request(
        state,
        headers,
        payload,
        ModelApiSurface::SystemOne,
        "/instances/systemone",
        prepare_upstream_body as PrepareUpstreamBody,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn request() -> Value {
        json!({"model":"bit-id", "state":{"text":"charged twice"}, "questions":{"refund":{"type":"noul","instructions":"Was the customer charged twice?"}}})
    }

    #[test]
    fn azure_uses_deployment_names_and_native_assets_without_changing_questions() {
        let mut canonical = request();
        canonical["images"] = json!(["data:image/png;base64,AQ==", "data:image/jpeg;base64,Ag=="]);
        let body = azure_wire_body(&canonical, "my-decision-deployment").unwrap();
        assert_eq!(body["model"], "my-decision-deployment");
        assert_eq!(body["questions"], canonical["questions"]);
        assert_eq!(body["state"]["state"], canonical["state"]);
        assert_eq!(
            body["state"]["images"],
            json!(["image:flow_like_image_0", "image:flow_like_image_1"])
        );
        assert_eq!(
            body["assets"],
            json!({
                "flow_like_image_0":{"type":"image","format":"png","data_base64":"AQ=="},
                "flow_like_image_1":{"type":"image","format":"jpeg","data_base64":"Ag=="}
            })
        );
        assert!(body.get("images").is_none());
        assert!(body.get("messages").is_none());
        assert_eq!(canonical["images"].as_array().unwrap().len(), 2);

        canonical["state"] = json!("Review the photo");
        let body = azure_wire_body(&canonical, "my-decision-deployment").unwrap();
        assert_eq!(
            body["state"],
            "Review the photo\nimage:flow_like_image_0\nimage:flow_like_image_1"
        );
        canonical["images"] = json!(["https://example.com/image.png"]);
        assert!(azure_wire_body(&canonical, "my-decision-deployment").is_err());
    }

    #[test]
    fn azure_adapts_embedded_images_but_preserves_image_free_state() {
        let parts = json!([
            {"type":"text","text":"Review this photo"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AQ=="}}
        ]);
        let expected_parts = json!([
            {"type":"text","text":"Review this photo"},
            {"type":"text","text":"image:flow_like_image_0"}
        ]);
        for (state, expected) in [
            (parts.clone(), expected_parts.clone()),
            (
                json!([{"role":"user","content":parts}]),
                json!([{"role":"user","content":expected_parts}]),
            ),
            (
                json!({"messages":[{"role":"user","content":parts}],"ticket_id":7}),
                json!({"messages":[{"role":"user","content":expected_parts}],"ticket_id":7}),
            ),
        ] {
            let mut canonical = request();
            canonical["state"] = state;
            let body = azure_wire_body(&canonical, "decision").unwrap();
            assert_eq!(body["state"], expected);
            assert_eq!(body["assets"]["flow_like_image_0"]["data_base64"], "AQ==");
        }
        for state in [
            json!("plain text"),
            request()["state"].clone(),
            json!([1, 2]),
        ] {
            let mut canonical = request();
            canonical["state"] = state;
            let body = azure_wire_body(&canonical, "decision").unwrap();
            assert_eq!(body["state"], canonical["state"]);
            assert!(body.get("assets").is_none());
        }
    }

    #[test]
    fn azure_answers_may_identify_the_model_instead_of_the_deployment() {
        let response = json!({
            "model":"microsoft-decision-1.1",
            "answers":{
                "refund":{"type":"noul","noul":0.9},
                "team":{"type":"choice","choice":"billing","probabilities":{"billing":0.8,"support":0.2},"confidence":0.8},
                "urgency":{"type":"score","score":0.9,"legend":{"0":"Low","1":"High"},"probabilities":{"0":0.1,"1":0.9},"confidence":0.9}
            },
            "usage":{"input_tokens":50,"output_tokens":0}
        });
        let mut canonical = request();
        canonical["model"] = json!("my-decision-deployment");
        canonical["questions"]["team"] = json!({"type":"choice","instructions":"Which team?","criteria":{"billing":"Billing","support":"Support"}});
        canonical["questions"]["urgency"] =
            json!({"type":"score","instructions":"How urgent?","criteria":["Low","High"]});
        let body = azure_wire_body(&canonical, "my-decision-deployment").unwrap();
        assert_eq!(body["questions"], canonical["questions"]);
        let normalized =
            normalize_response(&serde_json::to_vec(&response).unwrap(), &canonical, "azure")
                .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&normalized).unwrap(),
            response
        );
    }
    #[test]
    fn cloudflare_wrapped_answers_and_usage_are_normalized_and_checked() {
        let native = json!({"model":"jev", "answers":{"refund":{"type":"noul","noul":0.9}},
            "usage":{"input_tokens":50,"output_tokens":12}});
        for value in [native.clone(), json!({"success":true,"result":native})] {
            let bytes = normalize_response(
                &serde_json::to_vec(&value).unwrap(),
                &request(),
                "cloudflare",
            )
            .unwrap();
            let result: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(result["answers"]["refund"]["noul"], 0.9);
            assert_eq!(result["usage"]["output_tokens"], 12);
            assert!(result.get("result").is_none());
        }
        for invalid in [
            json!({"success":false,"result":native}),
            json!({"model":"jev","answers":{}}),
            json!({"model":"jev","answers":{"refund":{"type":"noul","noul":2}}}),
        ] {
            assert!(
                normalize_response(
                    &serde_json::to_vec(&invalid).unwrap(),
                    &request(),
                    "cloudflare"
                )
                .is_err()
            );
        }
    }

    #[test]
    fn rejects_chat_and_transport_extensions_but_preserves_nested_data() {
        for field in [
            "stream",
            "endpoint",
            "headers",
            "provider",
            "max_tokens",
            "messages",
        ] {
            let mut body = request();
            body[field] = json!(true);
            assert!(validate_payload(&body).is_err(), "{field}");
        }
        let mut body = request();
        body["state"]["endpoint"] = json!("ordinary domain data");
        assert!(validate_payload(&body).is_ok());
    }
    #[test]
    fn relays_only_the_decision_contract_and_replaces_model() {
        let (body, stream) = prepare_upstream_body(
            &request(),
            "typesafe/jev-1.13",
            Some("user"),
            &HostedProvider::OpenRouter,
        );
        assert!(!stream);
        assert_eq!(body["model"], "typesafe/jev-1.13");
        assert!(
            body.get("user").is_none()
                && body.get("usage").is_none()
                && body.get("max_tokens").is_none()
        );
        assert_eq!(body["questions"], request()["questions"]);
    }
}
