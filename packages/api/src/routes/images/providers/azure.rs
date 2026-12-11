//! Azure AI Foundry image deployments. A Bit names one API flavor; request shape,
//! limits, usage and tariff belong to that flavor, never to a single model.

use std::collections::HashMap;

use flow_like::flow_like_model_provider::image_generation::HostedImageRequest;
use flow_like_types::reqwest::Url;
use serde_json::{Map, Value, json};

use crate::{
    error::ApiError,
    usage_accounting::{HostedRateSnapshot, TokenTariff},
};

const MEGAPIXEL: u64 = 1_048_576;
const MAX_PIXELS: u32 = 4_194_304;
const MAI_MIN_SIDE: u32 = 768;
const MAI_DEFAULT_MAX_PIXELS: u32 = 1_048_576;
const BFL_MIN_SIDE: u32 = 256;
const BFL_SIDE_MULTIPLE: u32 = 16;
const OPENAI_SIZES: [(&str, u32, u32); 3] = [
    ("1024x1024", 1024, 1024),
    ("1536x1024", 1536, 1024),
    ("1024x1536", 1024, 1536),
];
const ASPECT_SIZES: [(&str, u32, u32); 7] = [
    ("1:1", 1024, 1024),
    ("16:9", 1344, 768),
    ("9:16", 768, 1344),
    ("4:3", 1152, 864),
    ("3:4", 864, 1152),
    ("3:2", 1248, 832),
    ("2:3", 832, 1248),
];
/// gpt-image reports text output tokens next to its image tokens.
const OPENAI_TEXT_OUTPUT_ALLOWANCE: i64 = 256;
const TOKEN_PRICING: [&str; 2] = [
    "input_micro_usd_per_million_tokens",
    "output_micro_usd_per_million_tokens",
];
const MEGAPIXEL_PRICING: [&str; 2] = ["request_micro_usd", "additional_megapixel_micro_usd"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::routes::images) enum Flavor {
    /// `/openai/v1/images/generations`: fixed sizes, token usage.
    OpenAi,
    /// `/mai/v1/images/generations`: free dimensions, token usage.
    Mai { max_pixels: u32 },
    /// `/providers/blackforestlabs/v1/{route}`: billed per output megapixel.
    Bfl { route: String, max_pixels: u32 },
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::bad_request(message)
}

impl Flavor {
    pub(super) fn from_params(params: Option<&HashMap<String, Value>>) -> Result<Self, ApiError> {
        let empty = HashMap::new();
        let params = params.unwrap_or(&empty);
        let flavor = match params.get("flavor").and_then(Value::as_str) {
            Some("openai") => Self::OpenAi,
            Some("mai") => Self::Mai {
                max_pixels: max_pixels(
                    params,
                    MAI_MIN_SIDE * MAI_MIN_SIDE,
                    MAI_DEFAULT_MAX_PIXELS,
                )?,
            },
            Some("bfl") => Self::Bfl {
                route: bfl_route(params)?,
                max_pixels: max_pixels(params, BFL_MIN_SIDE * BFL_MIN_SIDE, MAX_PIXELS)?,
            },
            Some(other) => {
                return Err(bad(format!(
                    "Unknown Azure image flavor {other:?}; use openai, mai or bfl"
                )));
            }
            None => {
                return Err(bad(
                    "Azure images require a flavor provider parameter: openai, mai or bfl",
                ));
            }
        };
        let accepted: &[&str] = match flavor {
            Self::OpenAi => &[],
            Self::Mai { .. } => &["max_pixels"],
            Self::Bfl { .. } => &["route", "max_pixels"],
        };
        if let Some(key) = params.keys().find(|key| {
            !matches!(key.as_str(), "tier" | "flavor") && !accepted.contains(&key.as_str())
        }) {
            return Err(bad(format!(
                "Azure {} images do not accept the provider parameter {key:?}; credentials and endpoints belong to the server",
                flavor.name()
            )));
        }
        Ok(flavor)
    }

    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Mai { .. } => "mai",
            Self::Bfl { .. } => "bfl",
        }
    }

    pub(super) fn endpoint(&self) -> &'static str {
        match self {
            Self::OpenAi => "azure-openai",
            Self::Mai { .. } => "azure-mai",
            Self::Bfl { .. } => "azure-bfl",
        }
    }
}

fn max_pixels(params: &HashMap<String, Value>, min: u32, default: u32) -> Result<u32, ApiError> {
    let Some(value) = params.get("max_pixels") else {
        return Ok(default);
    };
    value
        .as_u64()
        .filter(|value| (u64::from(min)..=u64::from(MAX_PIXELS)).contains(value))
        .map(|value| value as u32)
        .ok_or_else(|| {
            bad(format!(
                "Azure image max_pixels must be an integer between {min} and {MAX_PIXELS}"
            ))
        })
}

fn bfl_route(params: &HashMap<String, Value>) -> Result<String, ApiError> {
    let route = params.get("route").and_then(Value::as_str).ok_or_else(|| {
        bad("Azure bfl images require a route provider parameter, such as flux-2-pro")
    })?;
    let valid = (1..=64).contains(&route.len())
        && route
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && route.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(&byte)
        })
        && !route.contains("..");
    if !valid {
        return Err(bad(
            "Azure bfl route must be 1-64 lowercase letters, digits, dots or hyphens",
        ));
    }
    Ok(route.to_owned())
}

/// The resource root of `HOSTED_AZURE_ENDPOINT`, whichever API path it was configured with.
fn resource_root(endpoint: &str) -> Result<&str, ApiError> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    let valid = Url::parse(endpoint).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    });
    if !valid {
        return Err(ApiError::service_unavailable(
            "HOSTED_AZURE_ENDPOINT must be an https resource URL without credentials or query",
        ));
    }
    let endpoint = [
        "/chat/completions",
        "/responses",
        "/systemone",
        "/images/generations",
    ]
    .iter()
    .find_map(|suffix| endpoint.strip_suffix(suffix))
    .unwrap_or(endpoint);
    Ok([
        "/providers/microsoft/v1",
        "/openai/v1",
        "/mai/v1",
        "/providers/microsoft",
        "/openai",
        "/v1",
    ]
    .iter()
    .find_map(|suffix| endpoint.strip_suffix(suffix))
    .unwrap_or(endpoint))
}

pub(super) fn url(endpoint: &str, flavor: &Flavor) -> Result<String, ApiError> {
    let root = resource_root(endpoint)?;
    Ok(match flavor {
        Flavor::OpenAi => format!("{root}/openai/v1/images/generations"),
        Flavor::Mai { .. } => format!("{root}/mai/v1/images/generations"),
        Flavor::Bfl { route, .. } => {
            format!("{root}/providers/blackforestlabs/v1/{route}?api-version=preview")
        }
    })
}

fn openai_size(request: &HostedImageRequest) -> Result<(&'static str, u32, u32), ApiError> {
    let size = match (request.size.as_deref(), request.aspect_ratio.as_deref()) {
        (Some(size), _) => size,
        (None, None | Some("1:1")) => "1024x1024",
        (None, Some("3:2")) => "1536x1024",
        (None, Some("2:3")) => "1024x1536",
        (None, Some(_)) => {
            return Err(bad(
                "Azure openai images support the aspect ratios 1:1, 3:2 and 2:3",
            ));
        }
    };
    OPENAI_SIZES
        .iter()
        .find(|(name, ..)| *name == size)
        .copied()
        .ok_or_else(|| {
            bad("Azure openai images support the sizes 1024x1024, 1536x1024 and 1024x1536")
        })
}

fn dimensions(flavor: &Flavor, request: &HostedImageRequest) -> Result<(u32, u32), ApiError> {
    let (min_side, multiple, max_pixels) = match flavor {
        Flavor::OpenAi => {
            let (_, width, height) = openai_size(request)?;
            return Ok((width, height));
        }
        Flavor::Mai { max_pixels } => (MAI_MIN_SIDE, 1, *max_pixels),
        Flavor::Bfl { max_pixels, .. } => (BFL_MIN_SIDE, BFL_SIDE_MULTIPLE, *max_pixels),
    };
    let (width, height) = match request.size.as_deref() {
        Some(size) => size
            .split_once('x')
            .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)))
            .ok_or_else(|| bad("Image size must be WIDTHxHEIGHT"))?,
        None => {
            let ratio = request.aspect_ratio.as_deref().unwrap_or("1:1");
            ASPECT_SIZES
                .iter()
                .find(|(name, ..)| *name == ratio)
                .map(|(_, width, height)| (*width, *height))
                .ok_or_else(|| bad(format!("Unsupported image aspect ratio {ratio}")))?
        }
    };
    if width < min_side
        || height < min_side
        || width % multiple != 0
        || height % multiple != 0
        || u64::from(width) * u64::from(height) > u64::from(max_pixels)
    {
        return Err(bad(format!(
            "Azure {} images need each side at least {min_side} px and a multiple of {multiple}, with at most {max_pixels} pixels; {width}x{height} does not fit",
            flavor.name()
        )));
    }
    Ok((width, height))
}

fn only_default_style(flavor: &Flavor, request: &HostedImageRequest) -> Result<(), ApiError> {
    if request.seed.is_some() && !matches!(flavor, Flavor::Bfl { .. }) {
        return Err(bad(format!(
            "Azure {} images do not accept a seed",
            flavor.name()
        )));
    }
    if matches!(flavor, Flavor::OpenAi) {
        return Ok(());
    }
    if [&request.quality, &request.background]
        .into_iter()
        .flatten()
        .any(|value| value != "auto")
    {
        return Err(bad(format!(
            "Azure {} images do not accept quality or background options",
            flavor.name()
        )));
    }
    Ok(())
}

pub(super) fn wire_body(
    flavor: &Flavor,
    deployment: &str,
    request: &HostedImageRequest,
) -> Result<Value, ApiError> {
    if request.negative_prompt.is_some() {
        return Err(bad(format!(
            "Azure {} images do not accept a separate negative prompt",
            flavor.name()
        )));
    }
    only_default_style(flavor, request)?;
    let format = request.output_format.as_deref();
    match flavor {
        Flavor::OpenAi => {
            if request.background.as_deref() == Some("transparent") && format == Some("jpeg") {
                return Err(bad("A transparent background requires PNG or WebP output"));
            }
            let mut body = json!({
                "model": deployment,
                "prompt": request.prompt,
                "size": openai_size(request)?.0,
                "n": 1,
            });
            for (key, value) in [
                ("quality", &request.quality),
                ("output_format", &request.output_format),
                ("background", &request.background),
            ] {
                if let Some(value) = value {
                    body[key] = json!(value);
                }
            }
            Ok(body)
        }
        Flavor::Mai { .. } => {
            if format.is_some_and(|format| format != "png") {
                return Err(bad("Azure mai images are always PNG"));
            }
            let (width, height) = dimensions(flavor, request)?;
            Ok(json!({
                "model": deployment,
                "prompt": request.prompt,
                "width": width,
                "height": height,
            }))
        }
        Flavor::Bfl { .. } => {
            if format == Some("webp") {
                return Err(bad("Azure bfl images support PNG or JPEG output"));
            }
            let (width, height) = dimensions(flavor, request)?;
            let mut body = json!({
                "model": deployment,
                "prompt": request.prompt,
                "width": width,
                "height": height,
            });
            if let Some(format) = format {
                body["output_format"] = json!(format);
            }
            if let Some(seed) = request.seed {
                body["seed"] = json!(seed);
            }
            Ok(body)
        }
    }
}

/// Numeric usage fields only: responses can echo prompts next to their counters.
pub(super) fn usage(flavor: &Flavor, response: &Value) -> Option<Value> {
    let (source, fields): (&str, &[(&str, &str)]) = match flavor {
        Flavor::OpenAi => (
            "/usage",
            &[
                ("input_tokens", "/input_tokens"),
                ("output_tokens", "/output_tokens"),
                ("total_tokens", "/total_tokens"),
                ("input_text_tokens", "/input_tokens_details/text_tokens"),
                ("input_image_tokens", "/input_tokens_details/image_tokens"),
                ("output_text_tokens", "/output_tokens_details/text_tokens"),
                ("output_image_tokens", "/output_tokens_details/image_tokens"),
            ],
        ),
        Flavor::Mai { .. } => (
            "/usage",
            &[
                ("num_input_text_tokens", "/num_input_text_tokens"),
                ("num_input_image_tokens", "/num_input_image_tokens"),
                ("num_output_tokens", "/num_output_tokens"),
                ("num_web_calls", "/num_web_calls"),
            ],
        ),
        Flavor::Bfl { .. } => (
            "/request_meta",
            &[
                ("input_mp", "/input_mp"),
                ("output_mp", "/output_mp"),
                ("total_pixels", "/total_pixels"),
                ("reported_credits", "/cost"),
            ],
        ),
    };
    let source = response.pointer(source).filter(|value| value.is_object())?;
    let mut result = Map::new();
    for (name, pointer) in fields {
        if let Some(value) = source.pointer(pointer).filter(|value| value.is_number()) {
            result.insert((*name).into(), value.clone());
        }
    }
    Some(Value::Object(result))
}

fn billed_tokens(flavor: &Flavor, usage: Option<&Value>) -> Option<(i64, i64)> {
    let usage = usage?;
    let count = |key: &str| {
        usage
            .get(key)
            .and_then(Value::as_i64)
            .filter(|count| *count >= 0)
    };
    match flavor {
        Flavor::OpenAi => Some((count("input_tokens")?, count("output_tokens")?)),
        Flavor::Mai { .. } => Some((
            count("num_input_text_tokens")?
                .saturating_add(count("num_input_image_tokens").unwrap_or(0)),
            count("num_output_tokens")?,
        )),
        Flavor::Bfl { .. } => None,
    }
}

/// Input and output tokens one request is expected to bill, for its reservation.
pub(super) fn estimated_tokens(
    flavor: &Flavor,
    request: &HostedImageRequest,
) -> Result<(i64, i64), ApiError> {
    let prompt = (request.prompt.chars().count() / 2 + 16) as i64;
    match flavor {
        Flavor::OpenAi => {
            let (_, width, height) = openai_size(request)?;
            let square = width == height;
            let image = match (request.quality.as_deref(), square) {
                (Some("low"), true) => 272,
                (Some("low"), false) => 408,
                (Some("medium"), true) => 1_056,
                (Some("medium"), false) => 1_584,
                (_, true) => 4_160,
                (_, false) => 6_240,
            };
            Ok((prompt, image + OPENAI_TEXT_OUTPUT_ALLOWANCE))
        }
        Flavor::Mai { .. } => {
            let (width, height) = dimensions(flavor, request)?;
            Ok((
                prompt,
                (u64::from(width) * u64::from(height)).div_ceil(1024) as i64,
            ))
        }
        Flavor::Bfl { .. } => Ok((0, 0)),
    }
}

/// Token flavors bill text input and image output tokens; bfl bills the first
/// output megapixel and each further started megapixel of this request.
pub(super) fn tariff(
    flavor: &Flavor,
    pricing: &Map<String, Value>,
    request: Option<&HostedImageRequest>,
) -> Result<TokenTariff, ApiError> {
    let accepted: &[&str] = match flavor {
        Flavor::OpenAi | Flavor::Mai { .. } => &TOKEN_PRICING,
        Flavor::Bfl { .. } => &MEGAPIXEL_PRICING,
    };
    if let Some(key) = pricing.keys().find(|key| !accepted.contains(&key.as_str())) {
        return Err(bad(format!(
            "Azure {} image pricing accepts {} only, not {key:?}",
            flavor.name(),
            accepted.join(" and ")
        )));
    }
    let amount = |key: &str| {
        pricing
            .get(key)
            .and_then(Value::as_i64)
            .filter(|amount| *amount >= 0)
            .ok_or_else(|| {
                bad(format!(
                    "Azure {} image pricing requires {key} as a nonnegative integer",
                    flavor.name()
                ))
            })
    };
    if !matches!(flavor, Flavor::Bfl { .. }) {
        return Ok(TokenTariff {
            input_micro_usd_per_million_tokens: amount(TOKEN_PRICING[0])?,
            output_micro_usd_per_million_tokens: amount(TOKEN_PRICING[1])?,
            request_micro_usd: 0,
        });
    }
    let first = amount(MEGAPIXEL_PRICING[0])?;
    let additional = amount(MEGAPIXEL_PRICING[1])?;
    let megapixels = match request {
        Some(request) => {
            let (width, height) = dimensions(flavor, request)?;
            (u64::from(width) * u64::from(height)).div_ceil(MEGAPIXEL)
        }
        None => 1,
    };
    Ok(TokenTariff {
        input_micro_usd_per_million_tokens: 0,
        output_micro_usd_per_million_tokens: 0,
        request_micro_usd: first
            .saturating_add(additional.saturating_mul(megapixels.saturating_sub(1) as i64)),
    })
}

pub(super) fn charge(
    flavor: &Flavor,
    usage: Option<&Value>,
    rate: &HostedRateSnapshot,
    request: &HostedImageRequest,
) -> super::Charge {
    if matches!(flavor, Flavor::Bfl { .. }) {
        return super::Charge {
            cost: Some(rate.request_micro_usd),
            input_tokens: 0,
            output_tokens: 0,
            source: "catalog_image_tariff",
        };
    }
    // Azure bills a completed image even when its usage block is missing.
    let (tokens, source) = match billed_tokens(flavor, usage) {
        Some(tokens) => (tokens, "catalog_token_tariff"),
        None => (
            estimated_tokens(flavor, request).unwrap_or((0, 0)),
            "catalog_token_estimate",
        ),
    };
    super::Charge {
        cost: Some(rate.provider_cost(tokens.0, tokens.1)),
        input_tokens: tokens.0,
        output_tokens: tokens.1,
        source,
    }
}

#[cfg(test)]
mod tests;
