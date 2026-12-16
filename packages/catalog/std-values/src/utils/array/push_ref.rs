use flow_like::flow::{
    board::Board,
    execution::{
        context::ExecutionContext,
        inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin, InlineVariable},
    },
    node::{Node, NodeLogic},
    pin::ValueType,
    variable::VariableType,
};
use flow_like_types::{Value, async_trait, bail};
use std::sync::Arc;

#[crate::register_node]
#[derive(Default)]
pub struct PushArrayRefNode {}

/// `run` pushes onto the variable's own value through its guard. Without a byte store the
/// value read materializes nothing, so the pushed value is the stored one.
struct InlinePushRef {
    var_ref: InlinePin,
    variable: Option<InlineVariable>,
    value: InlinePin,
    exec_out: InlinePin,
}

impl InlinePushRef {
    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        if io.has_byte_store() {
            return None;
        }
        let id = io.read(self.var_ref)?;
        let value = io.read(self.value)?;
        let cell = io.variable(self.variable.as_ref(), id.as_str()?)?;
        let mut guard = cell.try_lock().ok()?;
        if !matches!(&*guard, Value::Array(_) | Value::Null) {
            return None;
        }
        let value = Arc::unwrap_or_clone(value);
        match &mut *guard {
            Value::Array(items) => items.push(value),
            slot => *slot = Value::Array(vec![value]),
        }
        io.fire(self.exec_out, true);
        Some(())
    }
}

impl InlineOp for InlinePushRef {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

impl PushArrayRefNode {
    pub fn new() -> Self {
        PushArrayRefNode {}
    }
}

#[async_trait]
impl NodeLogic for PushArrayRefNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "array_push_ref",
            "Push (By Ref)",
            "Push an item directly into a variable array without copying. Much faster for large arrays.",
            "Utils/Array/By Reference",
        );
        node.set_flowscript_name("array", "pushRef");
        node.add_icon("/flow/icons/grip.svg");

        node.add_input_pin("exec_in", "In", "", VariableType::Execution);

        node.add_input_pin(
            "var_ref",
            "Variable Reference",
            "Reference to the array variable to modify",
            VariableType::String,
        );

        node.add_input_pin(
            "value",
            "Value",
            "Value to push into the array",
            VariableType::Generic,
        );

        node.add_output_pin("exec_out", "Out", "", VariableType::Execution);

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        let var_ref = pins.input("var_ref")?;
        Some(Arc::new(InlinePushRef {
            var_ref,
            variable: pins.variable(var_ref),
            value: pins.input("value")?,
            exec_out: pins.exec_output("exec_out")?,
        }))
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;

        let var_ref: String = context.evaluate_pin("var_ref").await?;
        let value: Value = context.evaluate_pin("value").await?;

        let variable = context.get_variable(&var_ref).await?;
        let value_ref = variable.get_value();
        let mut guard = value_ref.lock().await;

        match &mut *guard {
            Value::Array(arr) => {
                arr.push(value);
            }
            Value::Null => {
                *guard = Value::Array(vec![value]);
            }
            _ => {
                bail!("Variable is not an array");
            }
        }

        context.activate_exec_pin("exec_out").await?;
        Ok(())
    }

    async fn on_update(&self, node: &mut Node, board: &Board) {
        node.error = None;

        let var_ref = match node.get_pin_by_name("var_ref") {
            Some(pin) => pin,
            None => return,
        };

        let var_ref_value = match var_ref.default_value.as_ref().and_then(|v| {
            let parsed: Value = flow_like_types::json::from_slice(v).ok()?;
            parsed.as_str().map(String::from)
        }) {
            Some(val) if !val.is_empty() => val,
            _ => {
                node.error = Some("No array variable selected".to_string());
                return;
            }
        };

        let variable = match board.get_any_variable(&var_ref_value) {
            Some(var) => var,
            None => {
                node.error = Some(format!("Variable '{}' not found", var_ref_value));
                return;
            }
        };

        if variable.value_type != ValueType::Array {
            node.error = Some(format!(
                "Variable '{}' is not an array (type: {:?})",
                variable.name, variable.value_type
            ));
        }
    }
}
