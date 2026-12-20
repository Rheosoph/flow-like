use flow_like::flow::{
    execution::{
        context::ExecutionContext,
        inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin},
    },
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_types::async_trait;
use std::sync::Arc;

#[crate::register_node]
#[derive(Default)]
pub struct BranchNode {}

struct InlineBranch {
    condition: InlinePin,
    on_true: InlinePin,
    on_false: InlinePin,
}

impl InlineOp for InlineBranch {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        let Some(condition) = io.read_bool(self.condition) else {
            return Inline::Fallback;
        };
        io.fire(self.on_true, condition);
        io.fire(self.on_false, !condition);
        Inline::Done
    }
}

impl BranchNode {
    pub fn new() -> Self {
        BranchNode {}
    }
}

#[async_trait]
impl NodeLogic for BranchNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "control_branch",
            "Branch",
            "Branches the flow based on a condition",
            "Control",
        );
        node.set_flowscript_name("control", "branch");
        node.add_icon("/flow/icons/split.svg");

        node.add_input_pin("exec_in", "Input", "Trigger Pin", VariableType::Execution);
        node.add_input_pin(
            "condition",
            "Condition",
            "The condition to evaluate",
            VariableType::Boolean,
        )
        .set_default_value(Some(flow_like_types::json::json!(true)));

        node.add_output_pin(
            "true",
            "True",
            "The flow to follow if the condition is true",
            VariableType::Execution,
        );
        node.add_output_pin(
            "false",
            "False",
            "The flow to follow if the condition is false",
            VariableType::Execution,
        );

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(InlineBranch {
            condition: pins.input("condition")?,
            on_true: pins.exec_output("true")?,
            on_false: pins.exec_output("false")?,
        }))
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        let condition = context.evaluate_pin::<bool>("condition").await?;

        let true_pin = context.get_pin_by_name("true").await?;
        let false_pin = context.get_pin_by_name("false").await?;

        context.deactivate_exec_pin_ref(&true_pin).await?;
        context.deactivate_exec_pin_ref(&false_pin).await?;

        if condition {
            context.activate_exec_pin_ref(&true_pin).await?;
            context.deactivate_exec_pin_ref(&false_pin).await?;

            return Ok(());
        }

        context.deactivate_exec_pin_ref(&true_pin).await?;
        context.activate_exec_pin_ref(&false_pin).await?;

        return Ok(());
    }
}
