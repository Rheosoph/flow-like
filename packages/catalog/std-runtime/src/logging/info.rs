use flow_like::flow::pin::ValueType;
use flow_like::{
    flow::{
        board::Board,
        execution::{
            LogLevel,
            context::ExecutionContext,
            inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin},
        },
        node::{Node, NodeLogic},
        variable::VariableType,
    },
    state::ToastLevel,
};
use flow_like_types::{Value, async_trait};
use std::sync::Arc;

#[crate::register_node]
#[derive(Default)]
pub struct InfoNode {}

struct InlineInfo {
    message: InlinePin,
    toast: InlinePin,
    exec_out: InlinePin,
}

impl InlineInfo {
    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        if io.read_bool(self.toast)? || !io.can_log() {
            return None;
        }
        let message = io.read_cell(self.message)?;
        io.log(&message.scalar_text()?, LogLevel::Info);
        io.fire(self.exec_out, true);
        Some(())
    }
}

impl InlineOp for InlineInfo {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

impl InfoNode {
    pub fn new() -> Self {
        InfoNode {}
    }
}

#[async_trait]
impl NodeLogic for InfoNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "log_info",
            "Print Info",
            "Print Debugging Information",
            "Logging",
        );
        node.set_flowscript_name("log", "info");
        node.add_icon("/flow/icons/log-info.svg");

        node.add_input_pin("exec_in", "Input", "Trigger Pin", VariableType::Execution);

        node.add_input_pin(
            "message",
            "Message",
            "The message to log",
            VariableType::Generic,
        )
        .set_default_value(Some(flow_like_types::json::json!("")));

        node.add_input_pin(
            "toast",
            "On Screen?",
            "Should the user see a toast popping up?",
            VariableType::Boolean,
        )
        .set_default_value(Some(flow_like_types::json::json!(false)));

        node.add_output_pin(
            "exec_out",
            "Output",
            "The flow to follow if the condition is true",
            VariableType::Execution,
        );

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(InlineInfo {
            message: pins.input("message")?,
            toast: pins.input("toast")?,
            exec_out: pins.exec_output("exec_out")?,
        }))
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        let output = context.get_pin_by_name("exec_out").await?;
        context.deactivate_exec_pin_ref(&output).await?;

        let should_toast = context.evaluate_pin::<bool>("toast").await?;
        let message = context.evaluate_pin::<Value>("message").await?;

        let string_message = match message {
            Value::String(s) => s,
            other => flow_like_types::json::to_string(&other)
                .unwrap_or_else(|_| "<unserializable value>".to_string()),
        };

        if should_toast {
            context
                .toast_message(&string_message, ToastLevel::Info)
                .await?;
        }

        context.log_message(&string_message, LogLevel::Info);
        context.activate_exec_pin_ref(&output).await?;

        return Ok(());
    }

    async fn on_update(&self, node: &mut Node, board: &Board) {
        let _ = node.match_type("message", board, None, Some(ValueType::Normal));
    }
}
