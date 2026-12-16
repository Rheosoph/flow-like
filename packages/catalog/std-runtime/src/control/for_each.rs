use flow_like::flow::{
    board::Board,
    cell::ArrayItems,
    execution::{
        LogLevel,
        context::ExecutionContext,
        drive::{self, Drive, DriveEvent, DriveState, Driving},
    },
    node::{Node, NodeLogic},
    pin::{PinOptions, ValueType},
    variable::VariableType,
};
use flow_like_types::{Value, async_trait};

#[crate::register_node]
#[derive(Default)]
pub struct LoopNode {}

impl LoopNode {
    pub fn new() -> Self {
        LoopNode {}
    }
}

pub(super) async fn read_items(
    context: &mut ExecutionContext,
) -> flow_like_types::Result<ArrayItems> {
    context
        .evaluate_array_items("array")
        .await?
        .ok_or(flow_like_types::anyhow!("Array value is not an array"))
}

pub(super) async fn finish_loop(context: &mut ExecutionContext) -> flow_like_types::Result<Drive> {
    context.deactivate_exec_pin("exec_out").await?;
    context.activate_exec_pin("done").await?;
    Ok(Drive::Done)
}

/// Publishes the item at `state.step` on the `value` and `index` pins and asks for the body,
/// or finishes the loop past the last item.
pub(super) async fn next_item(
    context: &mut ExecutionContext,
    state: &mut DriveState,
    breakable: bool,
) -> flow_like_types::Result<Drive> {
    let index = state.step as usize;
    if index >= state.items()?.len() {
        return finish_loop(context).await;
    }
    if context.is_cancelled() {
        context.log_message(
            &format!("Execution cancelled, stopping loop at iteration {}", index),
            LogLevel::Warn,
        );
        context.deactivate_exec_pin("exec_out").await?;
        return Err(flow_like_types::anyhow!("Execution was cancelled"));
    }
    let item = state.items()?.take(index).unwrap_or(Value::Null);
    let index_value = Value::from(index);
    let value = state.pin(context, "value").await?;
    let index_pin = state.pin(context, "index").await?;
    context.override_pin_value_if_active(&value.id, &item);
    context.override_pin_value_if_active(&index_pin.id, &index_value);
    value.set_value(item).await;
    index_pin.set_value(index_value).await;
    body(context, state, breakable).await
}

/// The loop body's chains: found on the first iteration, repeated on the later ones. A
/// breakable loop runs them guarded and hears every chain's end, to check its break pin.
pub(super) async fn body(
    context: &ExecutionContext,
    state: &DriveState,
    breakable: bool,
) -> flow_like_types::Result<Drive> {
    if state.step > 0 {
        return Ok(Drive::Repeat);
    }
    let roots = context
        .get_pin_by_name("exec_out")
        .await?
        .get_connected_nodes();
    Ok(Drive::Chains {
        roots,
        guarded: breakable,
        ok_ends: breakable,
    })
}

impl Driving for LoopNode {
    async fn drive(
        &self,
        context: &mut ExecutionContext,
        state: &mut DriveState,
        event: DriveEvent,
    ) -> flow_like_types::Result<Drive> {
        match event {
            DriveEvent::Start => {
                context.deactivate_exec_pin("done").await?;
                state.items = Some(read_items(context).await?);
                context.activate_exec_pin("exec_out").await?;
                next_item(context, state, false).await
            }
            DriveEvent::Chain(Err(error)) => {
                context.deactivate_exec_pin("exec_out").await?;
                Err(flow_like_types::anyhow!(
                    "For Each failed at iteration {}: {:?}",
                    state.step,
                    error
                ))
            }
            DriveEvent::Chain(Ok(())) => Ok(Drive::Continue),
            DriveEvent::ChainsDone => {
                state.step += 1;
                next_item(context, state, false).await
            }
        }
    }
}

#[async_trait]
impl NodeLogic for LoopNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "control_for_each",
            "For Each",
            "Loops over an array and stops on the first unhandled iteration error.",
            "Control",
        );
        node.set_flowscript_name("control", "forEach");
        node.add_icon("/flow/icons/for-each.svg");

        node.add_input_pin("exec_in", "Input", "Trigger Pin", VariableType::Execution);
        node.add_input_pin("array", "Array", "Array to Loop", VariableType::Generic)
            .set_value_type(ValueType::Array)
            .set_options(
                PinOptions::new()
                    .set_enforce_generic_value_type(true)
                    .build(),
            );

        node.add_output_pin(
            "exec_out",
            "For Each Element",
            "Executes the current item",
            VariableType::Execution,
        );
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

        node.add_output_pin(
            "done",
            "Done",
            "Executes after the loop completes successfully.",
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

    async fn on_update(&self, node: &mut Node, board: &Board) {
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
