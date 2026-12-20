use flow_like::flow::cell::Cell;
use flow_like::flow::{
    execution::context::ExecutionContext,
    execution::inline::{InlineBinder, InlineOp},
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_types::{async_trait, json::json};
use std::sync::Arc;

#[crate::register_node]
#[derive(Default)]
pub struct MultiplyIntegerNode {}

impl MultiplyIntegerNode {
    pub fn new() -> Self {
        MultiplyIntegerNode {}
    }
}

#[async_trait]
impl NodeLogic for MultiplyIntegerNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "int_multiply",
            "* (Int)",
            "Multiplies two Integers",
            "Math/Int",
        );
        node.set_flowscript_name("int", "multiply");
        node.set_receiver("integer1");
        node.add_icon("/flow/icons/sigma.svg");

        node.add_input_pin(
            "integer1",
            "Integer 1",
            "Input Integer",
            VariableType::Integer,
        );
        node.add_input_pin(
            "integer2",
            "Integer 2",
            "Input Integer",
            VariableType::Integer,
        );

        node.add_output_pin(
            "product",
            "Product",
            "Product of the two integers",
            VariableType::Integer,
        );

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        super::inline::IntBinary::bind(pins, "product", |a, b| Some(Cell::I64(a * b)))
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        let integer1: i64 = context.evaluate_pin("integer1").await?;
        let integer2: i64 = context.evaluate_pin("integer2").await?;
        let product = integer1 * integer2;
        context.set_pin_value("product", json!(product)).await?;
        Ok(())
    }
}
