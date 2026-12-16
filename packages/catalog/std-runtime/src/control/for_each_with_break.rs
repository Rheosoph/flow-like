use super::for_each::{finish_loop, next_item, read_items};
use flow_like::flow::{
    board::Board,
    execution::{
        LogLevel,
        context::ExecutionContext,
        drive::{self, Drive, DriveEvent, DriveState, Driving},
        internal_node::InternalNode,
    },
    node::{Node, NodeLogic},
    pin::{PinOptions, ValueType},
    variable::VariableType,
};
use flow_like_types::{Value, async_trait};

#[crate::register_node]
#[derive(Default)]
pub struct ForEachWithBreakNode {}

impl ForEachWithBreakNode {
    pub fn new() -> Self {
        Self {}
    }
}

impl Driving for ForEachWithBreakNode {
    async fn drive(
        &self,
        context: &mut ExecutionContext,
        state: &mut DriveState,
        event: DriveEvent,
    ) -> flow_like_types::Result<Drive> {
        match event {
            DriveEvent::Start => {
                let break_pin = state.pin(context, "break").await?;
                if context.evaluate_pin_ref::<bool>(break_pin).await? {
                    context.log_message("ForEach(Break): breaking early", LogLevel::Debug);
                    return finish_loop(context).await;
                }
                context.deactivate_exec_pin("done").await?;
                context.deactivate_exec_pin("exec_out").await?;
                state.items = Some(read_items(context).await?);
                context.activate_exec_pin("exec_out").await?;
                next_item(context, state, true).await
            }
            DriveEvent::Chain(result) => {
                if let Err(error) = result {
                    context.log_message(
                        &format!("Error: {:?} in iteration {}", error, state.step),
                        LogLevel::Error,
                    );
                }
                match should_break(context, state).await {
                    Ok(true) => {
                        context.log_message(
                            &format!("ForEach(Break): breaking at index {}", state.step),
                            LogLevel::Debug,
                        );
                        finish_loop(context).await
                    }
                    Ok(false) => Ok(Drive::Continue),
                    Err(error) => {
                        context.log_message(
                            &format!("Error checking Break pin: {:?}", error),
                            LogLevel::Error,
                        );
                        Ok(Drive::Continue)
                    }
                }
            }
            DriveEvent::ChainsDone => {
                state.step += 1;
                next_item(context, state, true).await
            }
        }
    }
}

/// The break pin after a chain ended: the pure nodes it reads run again first, so a condition
/// over values the body changed sees them.
async fn should_break(
    context: &mut ExecutionContext,
    state: &mut DriveState,
) -> flow_like_types::Result<bool> {
    let break_pin = state.pin(context, "break").await?;
    InternalNode::refresh_pin_dependencies(context, &break_pin).await?;
    context.evaluate_pin_ref::<bool>(break_pin).await
}

#[async_trait]
impl NodeLogic for ForEachWithBreakNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "control_for_each_with_break",
            "For Each (Break)",
            "Loops over an Array; allows breaking early from inside the loop body.",
            "Control",
        );
        node.set_flowscript_name("control", "forEachWithBreak");
        node.add_icon("/flow/icons/for-each.svg");

        // Execution inputs
        node.add_input_pin("exec_in", "Input", "Trigger Pin", VariableType::Execution);
        node.add_input_pin(
            "break",
            "Break",
            "Trigger this to terminate the active loop early (callable from inside Loop Body)",
            VariableType::Boolean,
        )
        .set_default_value(Some(Value::from(false)));

        // Data input
        node.add_input_pin("array", "Array", "Array to Loop", VariableType::Generic)
            .set_value_type(ValueType::Array)
            .set_options(
                PinOptions::new()
                    .set_enforce_generic_value_type(true)
                    .build(),
            );

        // Execution outputs
        node.add_output_pin(
            "exec_out",
            "Loop Body",
            "Executes for the current item",
            VariableType::Execution,
        );
        node.add_output_pin(
            "done",
            "Completed",
            "Executes once looping has finished or was broken.",
            VariableType::Execution,
        );

        // Data outputs
        node.add_output_pin(
            "value",
            "Value",
            "The current item Value",
            VariableType::Generic,
        );
        node.add_output_pin(
            "index",
            "Index",
            "Current Array Index",
            VariableType::Integer,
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

    async fn on_update(&self, node: &mut Node, board: &Board) {
        // Keep generics in sync between array and value
        let _ = node.match_type(
            "array",
            board,
            Some(ValueType::Array),
            Some(ValueType::Array),
        );
        let _ = node.match_type(
            "value",
            board,
            Some(ValueType::Normal),
            Some(ValueType::Normal),
        );
        node.harmonize_type(vec!["array", "value"], true);
    }
}
