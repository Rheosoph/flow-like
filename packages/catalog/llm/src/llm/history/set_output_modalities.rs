use flow_like::flow::{
    execution::context::ExecutionContext,
    node::{Node, NodeLogic},
    pin::PinOptions,
    variable::VariableType,
};
use flow_like_model_provider::history::{DEFAULT_AUDIO_VOICE, History, OutputModality};
use flow_like_types::{async_trait, json::json};

#[crate::register_node]
#[derive(Default)]
pub struct SetHistoryOutputModalitiesNode {}

impl SetHistoryOutputModalitiesNode {
    pub fn new() -> Self {
        SetHistoryOutputModalitiesNode {}
    }
}

#[async_trait]
impl NodeLogic for SetHistoryOutputModalitiesNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "ai_generative_set_history_output_modalities",
            "Set History Output Modalities",
            "Asks downstream models to answer with images or speech besides text. The model must support the output: image models such as Gemini image or GPT image chat models draw, audio models such as gpt-audio speak. Read the media from the response with Last Content.",
            "AI/Generative/History",
        );
        node.set_flowscript_name("history", "setOutputModalities");
        node.set_receiver("history");
        node.add_icon("/flow/icons/history.svg");
        node.set_version(1);

        node.add_input_pin(
            "exec_in",
            "Input",
            "Initiate execution",
            VariableType::Execution,
        );

        node.add_input_pin(
            "history",
            "History",
            "Existing chat history to update",
            VariableType::Struct,
        )
        .set_schema::<History>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin(
            "images",
            "Images",
            "Let the model answer with images",
            VariableType::Boolean,
        )
        .set_default_value(Some(json!(false)));

        node.add_input_pin(
            "audio",
            "Audio",
            "Let the model answer with speech. The spoken answer arrives as one WAV file, its transcript as the text",
            VariableType::Boolean,
        )
        .set_default_value(Some(json!(false)));

        node.add_input_pin(
            "voice",
            "Voice",
            "Voice of the spoken answer, as the provider names it (for example alloy, nova or shimmer)",
            VariableType::String,
        )
        .set_default_value(Some(json!(DEFAULT_AUDIO_VOICE)));

        node.add_output_pin(
            "exec_out",
            "Output",
            "Signals completion after storing the output modalities",
            VariableType::Execution,
        );

        node.add_output_pin(
            "history_out",
            "History",
            "History updated with the output modalities",
            VariableType::Struct,
        )
        .set_schema::<History>();

        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;

        let mut history: History = context.evaluate_pin("history").await?;
        let images: bool = context.evaluate_pin("images").await?;
        let audio: bool = context.evaluate_pin("audio").await?;
        let voice: String = context.evaluate_pin("voice").await?;

        let media = [
            (images, OutputModality::Image),
            (audio, OutputModality::Audio),
        ]
        .into_iter()
        .filter_map(|(wanted, modality)| wanted.then_some(modality))
        .collect::<Vec<_>>();
        history.set_output_modalities(&media, Some(voice));

        context.set_pin_value("history_out", json!(history)).await?;
        context.activate_exec_pin("exec_out").await?;

        Ok(())
    }
}
