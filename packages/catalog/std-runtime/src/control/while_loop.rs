use super::for_each::{body, finish_loop};
use flow_like::flow::{
    execution::{
        LogLevel,
        context::ExecutionContext,
        drive::{self, Drive, DriveEvent, DriveState, Driving},
        internal_node::InternalNode,
    },
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_types::{async_trait, json::json};

#[crate::register_node]
#[derive(Default)]
pub struct WhileLoopNode {}

impl WhileLoopNode {
    pub fn new() -> Self {
        WhileLoopNode {}
    }
}

impl Driving for WhileLoopNode {
    async fn drive(
        &self,
        context: &mut ExecutionContext,
        state: &mut DriveState,
        event: DriveEvent,
    ) -> flow_like_types::Result<Drive> {
        match event {
            DriveEvent::Start => {
                context.deactivate_exec_pin("done").await?;
                state.limit = context.evaluate_pin("max_iter").await?;
                context.activate_exec_pin("exec_out").await?;
                Self::iteration(context, state).await
            }
            DriveEvent::Chain(result) => {
                if let Err(error) = result {
                    context.log_message(
                        &format!("Error: {:?} in iteration {}", error, state.step),
                        LogLevel::Error,
                    );
                }
                Ok(Drive::Continue)
            }
            DriveEvent::ChainsDone => {
                state.step += 1;
                Self::iteration(context, state).await
            }
        }
    }
}

#[async_trait]
impl NodeLogic for WhileLoopNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "control_while_loop",
            "While Loop",
            "Loop downstream execution in while loop",
            "Control",
        );
        node.set_flowscript_name("control", "whileLoop");
        node.add_icon("/flow/icons/for-each.svg");

        // inputs
        node.add_input_pin("exec_in", "Input", "Trigger Pin", VariableType::Execution);

        node.add_input_pin(
            "condition",
            "Condition",
            "Loop while this is true",
            VariableType::Boolean,
        )
        .set_default_value(Some(flow_like_types::json::json!(false)));

        node.add_input_pin(
            "max_iter",
            "Max",
            "Maximum number of iterations",
            VariableType::Integer,
        )
        .set_default_value(Some(json!(15)));

        // outputs
        node.add_output_pin(
            "exec_out",
            "Downstream Execution",
            "Downstream execution propagation",
            VariableType::Execution,
        );

        node.add_output_pin(
            "iter",
            "Iter",
            "Current iteration index",
            VariableType::Integer,
        );

        node.add_output_pin(
            "done",
            "Done",
            "Executes once loop terminates",
            VariableType::Execution,
        );

        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        drive::run(self, context).await
    }

    async fn drive(
        &self,
        context: &mut ExecutionContext,
        state: &mut DriveState,
        event: DriveEvent,
    ) -> flow_like_types::Result<Drive> {
        Driving::drive(self, context, state, event).await
    }
}

impl WhileLoopNode {
    async fn iteration(
        context: &mut ExecutionContext,
        state: &mut DriveState,
    ) -> flow_like_types::Result<Drive> {
        let i = state.step;
        if i >= state.limit {
            return finish_loop(context).await;
        }
        if context.is_cancelled() {
            context.log_message(
                &format!("Execution cancelled, stopping loop at iteration {}", i),
                LogLevel::Warn,
            );
            context.deactivate_exec_pin("exec_out").await?;
            return Err(flow_like_types::anyhow!("Execution was cancelled"));
        }
        if !InternalNode::trigger_missing_dependencies(context, &mut None, false).await {
            context.log_message(
                "Failed to re-trigger condition dependencies",
                LogLevel::Error,
            );
            return finish_loop(context).await;
        }
        let condition = state.pin(context, "condition").await?;
        if !context.evaluate_pin_ref::<bool>(condition).await? {
            return finish_loop(context).await;
        }
        let iter = state.pin(context, "iter").await?;
        let iter_value = json!(i);
        context.override_pin_value_if_active(&iter.id, &iter_value);
        iter.set_value(iter_value).await;
        body(context, state, false).await
    }
}
