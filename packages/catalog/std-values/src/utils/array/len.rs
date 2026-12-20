use flow_like::flow::{
    board::Board,
    cell::Cell,
    execution::{
        context::ExecutionContext,
        inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin},
    },
    node::{Node, NodeLogic},
    pin::ValueType,
    variable::VariableType,
};
use flow_like_types::{async_trait, json::json};
use std::sync::Arc;

#[crate::register_node]
#[derive(Default)]
pub struct ArrayLengthNode {}

/// `run` reads a JSON array through the byte store, which expands byte handles; an array
/// without any reads as stored.
struct InlineArrayLength {
    array: InlinePin,
    length: InlinePin,
}

impl InlineArrayLength {
    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let array = io.read_cell(self.array)?;
        if io.expands_cell(&array) {
            return None;
        }
        match array {
            Cell::Json(array) => {
                let length = Arc::new(json!(array.as_array().map_or(0, Vec::len)));
                io.accepts(self.length, &length).then_some(())?;
                io.write(self.length, length);
            }
            cell => {
                let length = Cell::from(cell.array_len().unwrap_or(0) as i64);
                io.accepts_cell(self.length, &length).then_some(())?;
                io.write_cell(self.length, length);
            }
        }
        Some(())
    }
}

impl InlineOp for InlineArrayLength {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

impl ArrayLengthNode {
    pub fn new() -> Self {
        ArrayLengthNode {}
    }
}

#[async_trait]
impl NodeLogic for ArrayLengthNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "array_length",
            "Array Length",
            "Gets the length of an array",
            "Utils/Array",
        );
        node.set_flowscript_name("array", "length");
        node.set_receiver("array");
        node.add_icon("/flow/icons/grip.svg");

        node.add_input_pin("array", "Array", "Input Array", VariableType::Generic)
            .set_value_type(ValueType::Array);

        node.add_output_pin(
            "length",
            "Length",
            "Length of the array",
            VariableType::Integer,
        );

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(InlineArrayLength {
            array: pins.input("array")?,
            length: pins.output("length")?,
        }))
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        if let Ok(cell) = context.evaluate_cell("array").await
            && !matches!(cell, Cell::Json(_))
        {
            let length = cell.array_len().unwrap_or(0) as i64;
            context.set_pin_cell("length", length).await?;
            return Ok(());
        }

        let array = context.evaluate_pin_to_ref_shared("array").await?;

        if let Some(array) = array.as_array() {
            context.set_pin_value("length", json!(array.len())).await?;
            return Ok(());
        }

        context.set_pin_value("length", json!(0)).await?;
        Ok(())
    }

    async fn on_update(&self, node: &mut Node, board: &Board) {
        let _ = node.match_type("array", board, Some(ValueType::Array), None);
    }
}
