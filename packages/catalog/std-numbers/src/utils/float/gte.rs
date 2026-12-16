use flow_like::flow::cell::Cell;
use flow_like::flow::execution::inline::{InlineBinder, InlineOp};
use flow_like::flow::{
    execution::context::ExecutionContext,
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_types::{async_trait, json::json};
use std::sync::Arc;

#[crate::register_node]
#[derive(Default)]
pub struct GreaterThanOrEqualFloatNode {}

impl GreaterThanOrEqualFloatNode {
    pub fn new() -> Self {
        GreaterThanOrEqualFloatNode {}
    }
}

#[async_trait]
impl NodeLogic for GreaterThanOrEqualFloatNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "float_greater_than_or_equal",
            ">= (Float)",
            "Checks if one float is greater than or equal to another",
            "Math/Float/Comparison",
        );
        node.set_flowscript_name("float", "greaterThanOrEqual");
        node.set_receiver("float1");
        node.add_icon("/flow/icons/sigma.svg");

        node.add_input_pin("float1", "Float 1", "First Float", VariableType::Float);
        node.add_input_pin("float2", "Float 2", "Second Float", VariableType::Float);

        node.add_output_pin(
            "is_greater_or_equal",
            "Is Greater or Equal",
            "True if float1 is greater than or equal to float2, false otherwise",
            VariableType::Boolean,
        );

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        super::inline::FloatOp::bind(
            pins,
            ["float1", "float2"],
            "is_greater_or_equal",
            |[a, b]| Some(Cell::Bool(a >= b)),
        )
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        let float1: f64 = context.evaluate_pin("float1").await?;
        let float2: f64 = context.evaluate_pin("float2").await?;

        let is_greater_or_equal = float1 >= float2;

        context
            .set_pin_value("is_greater_or_equal", json!(is_greater_or_equal))
            .await?;
        Ok(())
    }
}
