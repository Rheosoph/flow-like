use flow_like::flow::{
    board::Board,
    execution::{
        context::ExecutionContext,
        inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin, InlineRole, InlineUpdate},
    },
    node::{Node, NodeLogic},
    pin::ValueType,
    variable::VariableType,
};
use flow_like_types::{Value, async_trait, bail};
use std::sync::Arc;

#[crate::register_node]
#[derive(Default)]
pub struct SetIndexArrayNode {}

/// `run` reads typed, which expands byte handles when the run holds a byte store; the ops
/// leave a value that carries one to `run`.
struct InlineSetIndex {
    array_in: InlinePin,
    index: InlinePin,
    value: InlinePin,
    array_out: InlinePin,
    exec_out: InlinePin,
}

impl InlineSetIndex {
    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let array = io.read(self.array_in)?;
        if io.expands(&array) {
            return None;
        }
        let mut array = Arc::unwrap_or_clone(array);
        set_index(io, self.index, self.value, &mut array)?;
        let array_out = Arc::new(array);
        io.accepts(self.array_out, &array_out).then_some(())?;
        io.write(self.array_out, array_out);
        io.fire(self.exec_out, true);
        Some(())
    }
}

impl InlineOp for InlineSetIndex {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

/// The set applied to the array where it lives, for a fused `items = array::setIndex(items, i, x)`.
struct SetIndexInPlace {
    index: InlinePin,
    value: InlinePin,
}

impl InlineUpdate for SetIndexInPlace {
    fn update(&self, io: &mut InlineIo<'_>, subject: &mut Value) -> Inline {
        set_index(io, self.index, self.value, subject).into()
    }

    fn expands_handles(&self) -> bool {
        true
    }
}

/// Replaces the element as `run` does, or changes nothing where `run` fails or would expand
/// the value.
fn set_index(
    io: &InlineIo<'_>,
    index: InlinePin,
    value: InlinePin,
    array: &mut Value,
) -> Option<()> {
    let Value::Array(items) = array else {
        return None;
    };
    let index = usize::try_from(io.read_i64(index)?).ok()?;
    let value = io.read(value)?;
    if io.expands(&value) {
        return None;
    }
    *items.get_mut(index)? = Arc::unwrap_or_clone(value);
    Some(())
}

impl SetIndexArrayNode {
    pub fn new() -> Self {
        SetIndexArrayNode {}
    }
}

#[async_trait]
impl NodeLogic for SetIndexArrayNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "array_set_index",
            "Set Index",
            "Sets an element at a specific index in an array",
            "Utils/Array",
        );
        node.set_flowscript_name("array", "setIndex");
        node.set_receiver("array_in");
        node.add_icon("/flow/icons/grip.svg");

        node.add_input_pin("exec_in", "In", "", VariableType::Execution);

        node.add_input_pin("array_in", "Array", "Your Array", VariableType::Generic)
            .set_value_type(ValueType::Array);

        node.add_input_pin("index", "Index", "Index to set", VariableType::Integer);

        node.add_input_pin("value", "Value", "Value to set", VariableType::Generic);

        node.add_output_pin("exec_out", "Out", "", VariableType::Execution);

        node.add_output_pin(
            "array_out",
            "Array",
            "Adjusted Array",
            VariableType::Generic,
        )
        .set_value_type(ValueType::Array);

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(InlineSetIndex {
            array_in: pins.input("array_in")?,
            index: pins.input("index")?,
            value: pins.input("value")?,
            array_out: pins.output("array_out")?,
            exec_out: pins.exec_output("exec_out")?,
        }))
    }

    fn inline_role(&self, pins: &InlineBinder<'_>) -> Option<InlineRole> {
        Some(InlineRole::Update {
            subject_in: pins.input("array_in")?,
            subject_out: pins.output("array_out")?,
            exec_out: pins.exec_output("exec_out")?,
            update: Arc::new(SetIndexInPlace {
                index: pins.input("index")?,
                value: pins.input("value")?,
            }),
        })
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        let mut array: Vec<Value> = context.evaluate_pin("array_in").await?;
        let index: usize = context.evaluate_pin("index").await?;
        let value: Value = context.evaluate_pin("value").await?;

        let length = array.len();
        let Some(slot) = array.get_mut(index) else {
            bail!("Index {index} out of bounds (array length: {length})");
        };
        *slot = value;

        context
            .set_pin_value("array_out", Value::Array(array))
            .await?;
        context.activate_exec_pin("exec_out").await?;
        Ok(())
    }

    async fn on_update(&self, node: &mut Node, board: &Board) {
        let _ = node.match_type("array_out", board, Some(ValueType::Array), None);
        let _ = node.match_type("array_in", board, Some(ValueType::Array), None);
        let _ = node.match_type("value", board, Some(ValueType::Normal), None);
        node.harmonize_type(vec!["array_in", "array_out", "value"], true);
    }
}
