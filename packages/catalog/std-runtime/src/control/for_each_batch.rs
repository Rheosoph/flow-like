use super::for_each::{body, finish_loop, read_items};
use flow_like::flow::{
    board::Board,
    execution::{
        LogLevel,
        context::ExecutionContext,
        drive::{self, Drive, DriveEvent, DriveState, Driving},
    },
    node::{Node, NodeLogic},
    pin::{PinOptions, ValueType},
    variable::VariableType,
};
use flow_like_types::{Value, async_trait, json::json};

#[crate::register_node]
#[derive(Default)]
pub struct BatchLoopNode {}

impl BatchLoopNode {
    pub fn new() -> Self {
        BatchLoopNode {}
    }
}

impl Driving for BatchLoopNode {
    async fn drive(
        &self,
        context: &mut ExecutionContext,
        state: &mut DriveState,
        event: DriveEvent,
    ) -> flow_like_types::Result<Drive> {
        match event {
            DriveEvent::Start => {
                context.deactivate_exec_pin("done").await?;
                context.deactivate_exec_pin("exec_out").await?;
                state.limit = context.evaluate_pin::<i64>("batch_size").await?.max(1) as u64;
                state.items = Some(read_items(context).await?);
                context.activate_exec_pin("exec_out").await?;
                Self::batch(context, state).await
            }
            DriveEvent::Chain(result) => {
                if let Err(error) = result {
                    context.log_message(
                        &format!("Error: {:?} in batch {}", error, state.step),
                        LogLevel::Error,
                    );
                }
                Ok(Drive::Continue)
            }
            DriveEvent::ChainsDone => {
                state.step += 1;
                Self::batch(context, state).await
            }
        }
    }
}

#[async_trait]
impl NodeLogic for BatchLoopNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "control_for_each_batch",
            "For Each (Batch)",
            "Loops over an Array in batches, running the body once per slice of up to Batch Size elements",
            "Control",
        );
        node.set_flowscript_name("control", "forEachBatch");
        node.add_icon("/flow/icons/for-each.svg");

        node.add_input_pin("exec_in", "Input", "Trigger Pin", VariableType::Execution);
        node.add_input_pin("array", "Array", "Array to Loop", VariableType::Generic)
            .set_value_type(ValueType::Array)
            .set_options(
                PinOptions::new()
                    .set_enforce_generic_value_type(true)
                    .build(),
            );
        node.add_input_pin(
            "batch_size",
            "Batch Size",
            "Maximum number of elements per batch. Values below 1 are clamped to 1.",
            VariableType::Integer,
        )
        .set_default_value(Some(json!(10)));

        node.add_output_pin(
            "exec_out",
            "For Each Batch",
            "Executes once for the current batch",
            VariableType::Execution,
        );
        node.add_output_pin(
            "batch",
            "Batch",
            "The current slice, holding up to Batch Size elements",
            VariableType::Generic,
        )
        .set_value_type(ValueType::Array);
        node.add_output_pin(
            "index",
            "Batch Index",
            "Zero based index of the current batch",
            VariableType::Integer,
        );
        node.add_output_pin(
            "start_index",
            "Start Index",
            "Index of the first element of this batch inside the source array",
            VariableType::Integer,
        );
        node.add_output_pin(
            "done",
            "Done",
            "Executes once the array is dealt with.",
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
            "batch",
            board,
            Some(ValueType::Array),
            Some(ValueType::Array),
        );
        node.harmonize_type(vec!["array", "batch"], true);
    }
}

impl BatchLoopNode {
    async fn batch(
        context: &mut ExecutionContext,
        state: &mut DriveState,
    ) -> flow_like_types::Result<Drive> {
        let i = state.step as usize;
        let batch_size = state.limit as usize;
        if i >= state.items()?.len().div_ceil(batch_size) {
            return finish_loop(context).await;
        }
        if context.is_cancelled() {
            context.log_message(
                &format!("Execution cancelled, stopping batch loop at batch {}", i),
                LogLevel::Warn,
            );
            context.deactivate_exec_pin("exec_out").await?;
            return Err(flow_like_types::anyhow!("Execution was cancelled"));
        }
        let batch = Value::Array(state.items()?.take_chunk(i * batch_size, batch_size));
        let index = Value::from(i);
        let start_index = Value::from(i * batch_size);
        let batch_pin = state.pin(context, "batch").await?;
        let index_pin = state.pin(context, "index").await?;
        let start_index_pin = state.pin(context, "start_index").await?;
        context.override_pin_value_if_active(&batch_pin.id, &batch);
        context.override_pin_value_if_active(&index_pin.id, &index);
        context.override_pin_value_if_active(&start_index_pin.id, &start_index);
        batch_pin.set_value(batch).await;
        index_pin.set_value(index).await;
        start_index_pin.set_value(start_index).await;
        body(context, state, false).await
    }
}
