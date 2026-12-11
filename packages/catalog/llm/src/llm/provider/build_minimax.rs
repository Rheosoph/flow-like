use std::collections::HashMap;

use flow_like::{
    bit::{Bit, BitModelClassification, BitTypes, VLMParameters},
    flow::{
        execution::context::ExecutionContext,
        node::{Node, NodeLogic, NodeScores},
        pin::PinOptions,
        variable::VariableType,
    },
};
use flow_like_model_provider::{
    image_generation::MINIMAX_PROVIDER,
    provider::{ImageGenerationModelProvider, ModelApiSurface, ModelProvider},
};
use flow_like_storage::blake3;
use flow_like_types::{
    async_trait,
    json::{json, to_value},
};

const GLOBAL_REGION: &str = "Global";
const CHINA_REGION: &str = "China";
const GLOBAL_ENDPOINT: &str = "https://api.minimax.io/v1";
const CHINA_ENDPOINT: &str = "https://api.minimaxi.com/v1";
const CHINA_IMAGE_ENDPOINT: &str = "https://api.minimax.cn/v1";
const DEFAULT_MODEL_ID: &str = "MiniMax-M3.1-Flash";
const IMAGE_MODELS: [&str; 2] = ["MiniMax-H3-Image", "MiniMax-H3-Image-Highspeed"];
const SUPPORTED_MODEL_IDS: [&str; 5] = [
    DEFAULT_MODEL_ID,
    "MiniMax-M4",
    "MiniMax-M3",
    IMAGE_MODELS[0],
    IMAGE_MODELS[1],
];

fn endpoint_for_region(region: &str, model: &str) -> &'static str {
    match region {
        CHINA_REGION if IMAGE_MODELS.contains(&model) => CHINA_IMAGE_ENDPOINT,
        CHINA_REGION => CHINA_ENDPOINT,
        _ => GLOBAL_ENDPOINT,
    }
}

fn context_length_for_model(model_id: &str) -> u32 {
    match model_id {
        "MiniMax-M2.7" => 204_800,
        _ => 1_000_000,
    }
}

fn is_multimodal_model(model_id: &str) -> bool {
    matches!(model_id, "MiniMax-M4" | "MiniMax-M3")
}

fn build_bit(
    api_key: &str,
    region: &str,
    endpoint_override: &str,
    model_id: &str,
) -> flow_like_types::Result<Bit> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"minimax");

    let endpoint = if endpoint_override.trim().is_empty() {
        endpoint_for_region(region, model_id)
    } else {
        endpoint_override
    };

    let mut params = HashMap::new();
    params.insert("api_key".to_string(), json!(api_key));
    hasher.update(api_key.as_bytes());
    params.insert("endpoint".to_string(), json!(endpoint));
    hasher.update(endpoint.as_bytes());

    if !model_id.is_empty() {
        params.insert("model_id".to_string(), json!(model_id.to_owned()));
        hasher.update(model_id.as_bytes());
    }

    let bit_hash = hasher.finalize().to_hex().to_string();

    let is_image = IMAGE_MODELS.contains(&model_id);
    let provider = ModelProvider {
        api_surface: (!is_image).then_some(ModelApiSurface::ChatCompletions),
        provider_name: if is_image {
            MINIMAX_PROVIDER
        } else {
            "custom:openai"
        }
        .into(),
        model_id: Some(model_id.to_owned()),
        version: None,
        params: Some(params),
    };
    let (bit_type, parameters) = if is_image {
        (
            BitTypes::ImageGeneration,
            to_value(ImageGenerationModelProvider { provider })?,
        )
    } else {
        let kind = if is_multimodal_model(model_id) {
            BitTypes::Vlm
        } else {
            BitTypes::Llm
        };
        (
            kind,
            to_value(VLMParameters {
                context_length: context_length_for_model(model_id),
                model_classification: BitModelClassification::default(),
                data_classification: None,
                provider,
            })?,
        )
    };
    Ok(Bit {
        id: bit_hash,
        bit_type,
        parameters,
        ..Default::default()
    })
}

#[crate::register_node]
#[derive(Default)]
pub struct BuildMiniMaxNode {}

impl BuildMiniMaxNode {
    pub fn new() -> Self {
        BuildMiniMaxNode {}
    }
}

#[async_trait]
impl NodeLogic for BuildMiniMaxNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "ai_generative_build_minimax",
            "MiniMax Model",
            "Prepares a Bit for the MiniMax API using the provided credentials",
            "AI/Generative/Provider",
        );
        node.set_flowscript_name("ai.provider", "minimax");
        node.add_icon("/flow/icons/find_model.svg");
        node.set_version(5);

        node.set_scores(
            NodeScores::new()
                .set_privacy(4)
                .set_security(5)
                .set_performance(7)
                .set_governance(4)
                .set_reliability(6)
                .set_cost(6)
                .build(),
        );

        node.add_input_pin(
            "exec_in",
            "Input",
            "Execution trigger to build/update the provider Bit",
            VariableType::Execution,
        );

        node.add_input_pin(
            "region",
            "Region",
            "MiniMax API region used when no custom endpoint is provided",
            VariableType::String,
        )
        .set_default_value(Some(json!(GLOBAL_REGION)))
        .set_options(
            PinOptions::new()
                .set_valid_values(vec![GLOBAL_REGION.into(), CHINA_REGION.into()])
                .build(),
        );

        node.add_input_pin(
            "endpoint",
            "Endpoint",
            "Optional MiniMax API base URL override for a proxy",
            VariableType::String,
        )
        .set_default_value(Some(json!("")));

        node.add_input_pin(
            "api_key",
            "API Key",
            "MiniMax API key used for authentication",
            VariableType::String,
        )
        .set_default_value(Some(json!("")))
        .set_options(PinOptions::new().set_sensitive(true).build());

        node.add_input_pin(
            "model_id",
            "Model ID",
            "MiniMax model identifier to request",
            VariableType::String,
        )
        .set_default_value(Some(json!(DEFAULT_MODEL_ID)))
        .set_options(
            PinOptions::new()
                .set_valid_values(
                    SUPPORTED_MODEL_IDS
                        .iter()
                        .map(|value| (*value).into())
                        .collect(),
                )
                .build(),
        );

        node.add_output_pin(
            "exec_out",
            "Output",
            "Fires when the Bit is ready",
            VariableType::Execution,
        );
        node.add_output_pin(
            "model",
            "Model",
            "Bit containing the provider configuration",
            VariableType::Struct,
        )
        .set_schema::<Bit>();

        node.set_long_running(true);

        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;

        let api_key = context.evaluate_pin::<String>("api_key").await?;
        let region = context.evaluate_pin::<String>("region").await?;
        let endpoint_override = context.evaluate_pin::<String>("endpoint").await?;
        let model_id = context.evaluate_pin::<String>("model_id").await?;
        let bit = build_bit(&api_key, &region, &endpoint_override, &model_id)?;
        context
            .set_pin_value("model", flow_like_types::json::json!(bit))
            .await?;

        context.activate_exec_pin("exec_out").await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_current_models_and_regions() {
        let node = BuildMiniMaxNode::new().get_node();
        let region = node.get_pin_by_name("region").expect("region pin");
        let endpoint = node.get_pin_by_name("endpoint").expect("endpoint pin");
        let model = node.get_pin_by_name("model_id").expect("model pin");

        assert_eq!(node.version, Some(5));
        assert_eq!(
            SUPPORTED_MODEL_IDS,
            [
                "MiniMax-M3.1-Flash",
                "MiniMax-M4",
                "MiniMax-M3",
                "MiniMax-H3-Image",
                "MiniMax-H3-Image-Highspeed",
            ]
        );
        assert_eq!(
            model.default_value,
            Some(flow_like_types::json::to_vec(&json!("MiniMax-M3.1-Flash")).unwrap())
        );
        assert_eq!(
            region
                .options
                .as_ref()
                .and_then(|options| options.valid_values.as_ref()),
            Some(&vec![GLOBAL_REGION.into(), CHINA_REGION.into()])
        );
        assert_eq!(
            endpoint.default_value,
            Some(flow_like_types::json::to_vec(&json!("")).expect("endpoint default"))
        );
        assert_eq!(
            model
                .options
                .as_ref()
                .and_then(|options| options.valid_values.as_ref()),
            Some(&SUPPORTED_MODEL_IDS.map(String::from).to_vec())
        );
    }

    #[test]
    fn builds_image_bits_without_changing_chat_bits() {
        for model in IMAGE_MODELS {
            let bit = build_bit("test", CHINA_REGION, "", model).unwrap();
            assert_eq!(bit.bit_type, BitTypes::ImageGeneration);
            let image: ImageGenerationModelProvider =
                flow_like_types::json::from_value(bit.parameters).unwrap();
            assert_eq!(image.provider.provider_name, MINIMAX_PROVIDER);
            assert_eq!(image.provider.model_id.as_deref(), Some(model));
            assert_eq!(
                image.provider.params.unwrap()["endpoint"],
                CHINA_IMAGE_ENDPOINT
            );
        }
        let bit = build_bit("test", CHINA_REGION, "", DEFAULT_MODEL_ID).unwrap();
        assert_eq!(bit.bit_type, BitTypes::Llm);
        assert_eq!(bit.parameters["provider"]["provider_name"], "custom:openai");
        assert_eq!(
            bit.parameters["provider"]["params"]["endpoint"],
            CHINA_ENDPOINT
        );
    }

    #[test]
    fn maps_model_and_region_metadata() {
        assert_eq!(
            endpoint_for_region(GLOBAL_REGION, DEFAULT_MODEL_ID),
            GLOBAL_ENDPOINT
        );
        assert_eq!(
            endpoint_for_region(CHINA_REGION, DEFAULT_MODEL_ID),
            CHINA_ENDPOINT
        );
        for model in IMAGE_MODELS {
            assert_eq!(
                endpoint_for_region(GLOBAL_REGION, model),
                GLOBAL_ENDPOINT
            );
            assert_eq!(
                endpoint_for_region(CHINA_REGION, model),
                CHINA_IMAGE_ENDPOINT
            );
        }
        assert_eq!(context_length_for_model(DEFAULT_MODEL_ID), 1_000_000);
        assert_eq!(context_length_for_model("MiniMax-M2.7"), 204_800);
        assert!(!is_multimodal_model(DEFAULT_MODEL_ID));
        assert!(is_multimodal_model("MiniMax-M4"));
        assert_eq!(context_length_for_model("MiniMax-M4"), 1_000_000);
        assert!(is_multimodal_model("MiniMax-M3"));
        assert_eq!(context_length_for_model("MiniMax-M3"), 1_000_000);
        assert!(!is_multimodal_model("MiniMax-M2.7"));
    }
}