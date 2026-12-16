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
use flow_like_types::{Value, async_trait, json::json};
use std::sync::Arc;

#[crate::register_node]
#[derive(Default)]
pub struct GetArrayElementNode {}

/// `run` reads a JSON array through the byte store, which expands byte handles; without one
/// the value read is the stored one.
struct InlineArrayGet {
    array: InlinePin,
    index: InlinePin,
    element: InlinePin,
    success: InlinePin,
}

impl InlineArrayGet {
    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        if io.has_byte_store() {
            return None;
        }
        let array = io.read_cell(self.array)?;
        let index = usize::try_from(io.read_i64(self.index)?).ok();
        let (element, missing) = match &array {
            Cell::Json(array) => (
                index
                    .and_then(|index| array.as_array()?.get(index))
                    .map(|element| Cell::Json(Arc::new(element.clone()))),
                Cell::Json(Arc::new(Value::Null)),
            ),
            typed => (index.and_then(|index| typed.array_item(index)), Cell::Null),
        };
        let success = Arc::new(json!(element.is_some()));
        let element = element.unwrap_or(missing);
        (io.accepts_cell(self.element, &element) && io.accepts(self.success, &success))
            .then_some(())?;
        io.write_cell(self.element, element);
        io.write(self.success, success);
        Some(())
    }
}

impl InlineOp for InlineArrayGet {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

impl GetArrayElementNode {
    pub fn new() -> Self {
        GetArrayElementNode {}
    }
}

#[async_trait]
impl NodeLogic for GetArrayElementNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "array_get",
            "Get Element",
            "Gets an element from an array by index",
            "Utils/Array",
        );
        node.set_flowscript_name("array", "get");
        node.set_receiver("array_in");

        node.add_icon("/flow/icons/grip.svg");

        node.add_input_pin("array_in", "Array", "Your Array", VariableType::Generic)
            .set_value_type(ValueType::Array);

        node.add_input_pin(
            "index",
            "Index",
            "Index of the element to get",
            VariableType::Integer,
        );

        node.add_output_pin(
            "element",
            "Element",
            "Element at the specified index",
            VariableType::Generic,
        );

        node.add_output_pin(
            "success",
            "Success",
            "Was the get successful?",
            VariableType::Boolean,
        );

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(InlineArrayGet {
            array: pins.input("array_in")?,
            index: pins.input("index")?,
            element: pins.output("element")?,
            success: pins.output("success")?,
        }))
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        if let Ok(cell) = context.evaluate_cell("array_in").await
            && !matches!(cell, Cell::Json(_))
        {
            let index: i64 = context.evaluate_pin("index").await?;
            let element = usize::try_from(index)
                .ok()
                .and_then(|index| cell.array_item(index));
            let success = element.is_some();
            context
                .set_pin_cell("element", element.unwrap_or(Cell::Null))
                .await?;
            context.set_pin_value("success", json!(success)).await?;
            return Ok(());
        }

        let array_in = context.evaluate_pin_to_ref_shared("array_in").await?;
        let index: i64 = context.evaluate_pin("index").await?;

        let mut success = false;
        let mut element = Value::Null;

        if let Some(array) = array_in.as_array()
            && index >= 0
            && index < array.len() as i64
        {
            element = array[index as usize].clone();
            success = true;
        }

        context.set_pin_value("element", json!(element)).await?;
        context.set_pin_value("success", json!(success)).await?;
        Ok(())
    }

    async fn on_update(&self, node: &mut Node, board: &Board) {
        let _ = node.match_type("array_in", board, Some(ValueType::Array), None);
        let _ = node.match_type("element", board, Some(ValueType::Normal), None);
        node.harmonize_type(vec!["element", "array_in"], true);
    }
}
