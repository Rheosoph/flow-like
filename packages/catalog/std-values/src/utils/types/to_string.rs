use flow_like::flow::{
    board::Board,
    execution::{
        context::ExecutionContext,
        inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin},
    },
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_types::{Value, async_trait, json::json};
use std::sync::Arc;

use crate::utils::types::normalize_json_value;

#[crate::register_node]
#[derive(Default)]
pub struct ToStringNode {}

fn to_text(value: &Value, pretty: bool) -> flow_like_types::Result<String> {
    Ok(match value {
        Value::String(inner) => inner.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        _ => {
            let normalized_value = normalize_json_value(value.clone());
            if pretty {
                flow_like_types::json::to_string_pretty(&normalized_value)?
            } else {
                flow_like_types::json::to_string(&normalized_value)?
            }
        }
    })
}

/// `run` reads the value through the byte store, which expands byte handles; without one the
/// value read is the stored one.
struct InlineToString {
    value: InlinePin,
    pretty: InlinePin,
    string: InlinePin,
}

impl InlineToString {
    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        if io.has_byte_store() {
            return None;
        }
        let value = io.read(self.value)?;
        let pretty = io.read_bool(self.pretty)?;
        let string = Arc::new(Value::String(to_text(&value, pretty).ok()?));
        io.accepts(self.string, &string).then_some(())?;
        io.write(self.string, string);
        Some(())
    }
}

impl InlineOp for InlineToString {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

impl ToStringNode {
    pub fn new() -> Self {
        ToStringNode {}
    }
}

#[async_trait]
impl NodeLogic for ToStringNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "val_to_string",
            "To String",
            "Convert any object to String",
            "Utils/Conversions",
        );
        node.set_flowscript_name("json", "stringify");
        node.add_icon("/flow/icons/convert.svg");

        node.add_input_pin("value", "Value", "Input Value", VariableType::Generic);
        node.add_input_pin(
            "pretty",
            "Pretty?",
            "Should the struct be pretty printed?",
            VariableType::Boolean,
        )
        .set_default_value(Some(json!(true)));

        node.add_output_pin("string", "String", "Output String", VariableType::String);

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(InlineToString {
            value: pins.input("value")?,
            pretty: pins.input("pretty")?,
            string: pins.output("string")?,
        }))
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        let value = context.evaluate_pin_to_ref("value").await?;
        let pretty = context.evaluate_pin::<bool>("pretty").await?;
        let value = to_text(&value, pretty)?;
        context.set_pin_value("string", json!(value)).await?;
        Ok(())
    }

    async fn on_update(&self, node: &mut Node, board: &Board) {
        let _ = node.match_type("value", board, None, None);
    }
}
