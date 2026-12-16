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
pub struct MultiplyFloatNode {}

impl MultiplyFloatNode {
    pub fn new() -> Self {
        MultiplyFloatNode {}
    }
}

#[async_trait]
impl NodeLogic for MultiplyFloatNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "float_multiply",
            "* (Float)",
            "Multiplies two floats together",
            "Math/Float",
        );
        node.set_flowscript_name("float", "multiply");
        node.set_receiver("float1");
        node.add_icon("/flow/icons/sigma.svg");

        node.add_input_pin("float1", "Float 1", "First Float", VariableType::Float);
        node.add_input_pin("float2", "Float 2", "Second Float", VariableType::Float);

        node.add_output_pin(
            "product",
            "Product",
            "The product of the two floats",
            VariableType::Float,
        );

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        super::inline::FloatOp::bind(pins, ["float1", "float2"], "product", |[a, b]| {
            Some(Cell::F64(a * b))
        })
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        let float1: f64 = context.evaluate_pin("float1").await?;
        let float2: f64 = context.evaluate_pin("float2").await?;

        let product = float1 * float2;

        context.set_pin_value("product", json!(product)).await?;
        Ok(())
    }
}
