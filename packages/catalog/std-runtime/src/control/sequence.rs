use flow_like::flow::{
    execution::{
        context::ExecutionContext,
        drive::{self, Drive, DriveEvent, DriveState, Driving},
    },
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_types::async_trait;
use std::{collections::HashSet, sync::Arc};

#[crate::register_node]
#[derive(Default)]
pub struct SequenceNode {}

impl SequenceNode {
    pub fn new() -> Self {
        SequenceNode {}
    }
}

impl Driving for SequenceNode {
    async fn drive(
        &self,
        context: &mut ExecutionContext,
        _state: &mut DriveState,
        event: DriveEvent,
    ) -> flow_like_types::Result<Drive> {
        match event {
            DriveEvent::Start => {
                let mut pins = context.get_pins_by_name("exec_out").await?;
                pins.sort_by_key(|pin| pin.index);
                let mut seen = HashSet::new();
                let mut roots = Vec::with_capacity(pins.len());
                for pin in pins {
                    let _ = context.activate_exec_pin_ref(&pin).await;
                    for node in pin.get_connected_nodes() {
                        if seen.insert(Arc::as_ptr(&node) as usize) {
                            roots.push(node);
                        }
                    }
                }
                Ok(Drive::Chains {
                    roots,
                    guarded: true,
                    ok_ends: false,
                })
            }
            DriveEvent::Chain(_) => Ok(Drive::Continue),
            DriveEvent::ChainsDone => {
                for pin in context.get_pins_by_name("exec_out").await? {
                    let _ = context.deactivate_exec_pin_ref(&pin).await;
                }
                Ok(Drive::Done)
            }
        }
    }
}

#[async_trait]
impl NodeLogic for SequenceNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "control_sequence",
            "Sequence",
            "Sequential Execution",
            "Control",
        );
        node.set_flowscript_name("control", "sequence");
        node.add_icon("/flow/icons/sequence.svg");

        node.add_input_pin("exec_in", "Input", "Trigger Pin", VariableType::Execution);

        node.add_output_pin("exec_out", "Output", "Output Pin", VariableType::Execution);

        node.add_output_pin("exec_out", "Output", "Output Pin", VariableType::Execution);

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
