use super::path_utils::{
    can_set_by_segments, parse_path, set_value_by_path, set_value_by_segments,
};
use flow_like::flow::{
    board::Board,
    execution::{
        context::ExecutionContext,
        inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin, InlineRole, InlineUpdate},
    },
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_types::{Value, async_trait};
use std::sync::Arc;

#[crate::register_node]
#[derive(Default)]
pub struct SetStructFieldNode {}

/// `run` reads the struct and the value raw, so byte handles stay handles with or without a
/// byte store.
struct InlineSetField {
    struct_in: InlinePin,
    field: InlinePin,
    value: InlinePin,
    struct_out: InlinePin,
    exec_out: InlinePin,
}

impl InlineSetField {
    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let mut subject = Arc::unwrap_or_clone(io.read(self.struct_in)?);
        let field = io.read(self.field)?;
        let value = Arc::unwrap_or_clone(io.read(self.value)?);
        set_value_by_path(&mut subject, field.as_str()?, value).ok()?;
        let struct_out = Arc::new(subject);
        io.accepts(self.struct_out, &struct_out).then_some(())?;
        io.write(self.struct_out, struct_out);
        io.fire(self.exec_out, true);
        Some(())
    }
}

impl InlineOp for InlineSetField {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

/// The set applied to the struct where it lives, for a fused `s = struct::set(s, f, x)`. A
/// set that would fail leaves the struct untouched: `run` fails on a copy.
struct SetFieldInPlace {
    field: InlinePin,
    value: InlinePin,
}

impl SetFieldInPlace {
    fn apply(&self, io: &mut InlineIo<'_>, subject: &mut Value) -> Option<()> {
        let field = io.read(self.field)?;
        let segments = parse_path(field.as_str()?);
        can_set_by_segments(subject, &segments).then_some(())?;
        let value = Arc::unwrap_or_clone(io.read(self.value)?);
        set_value_by_segments(subject, &segments, value).ok()
    }
}

impl InlineUpdate for SetFieldInPlace {
    fn update(&self, io: &mut InlineIo<'_>, subject: &mut Value) -> Inline {
        self.apply(io, subject).into()
    }
}

impl SetStructFieldNode {
    pub fn new() -> Self {
        SetStructFieldNode {}
    }
}

#[async_trait]
impl NodeLogic for SetStructFieldNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "struct_set",
            "Set Field",
            "Sets a field in a struct (supports dot notation and array access)",
            "Structs/Fields",
        );
        node.set_flowscript_name("struct", "set");
        node.set_receiver("struct_in");
        node.add_icon("/flow/icons/struct.svg");

        node.add_input_pin(
            "exec_in",
            "Input",
            "Initiate Execution",
            VariableType::Execution,
        );

        node.add_output_pin(
            "exec_out",
            "Output",
            "Done with the Execution",
            VariableType::Execution,
        );
        node.add_output_pin("struct_out", "Struct", "Struct Out", VariableType::Struct)
            .set_open_schema();
        node.add_input_pin("struct_in", "Struct", "Struct In", VariableType::Struct)
            .set_open_schema();

        node.add_input_pin(
            "field",
            "Field",
            "Field selector (e.g., 'message.content' or 'items[0].name')",
            VariableType::String,
        );

        node.add_input_pin("value", "Value", "Value to set", VariableType::Generic);

        node
    }

    fn inline(&self, pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(InlineSetField {
            struct_in: pins.input("struct_in")?,
            field: pins.input("field")?,
            value: pins.input("value")?,
            struct_out: pins.output("struct_out")?,
            exec_out: pins.exec_output("exec_out")?,
        }))
    }

    fn inline_role(&self, pins: &InlineBinder<'_>) -> Option<InlineRole> {
        Some(InlineRole::Update {
            subject_in: pins.input("struct_in")?,
            subject_out: pins.output("struct_out")?,
            exec_out: pins.exec_output("exec_out")?,
            update: Arc::new(SetFieldInPlace {
                field: pins.input("field")?,
                value: pins.input("value")?,
            }),
        })
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;

        let mut old_struct = context.evaluate_pin_raw("struct_in").await?;
        let field = context.evaluate_pin::<String>("field").await?;
        let value = context.evaluate_pin_raw("value").await?;

        set_value_by_path(&mut old_struct, &field, value)?;

        context.set_pin_value("struct_out", old_struct).await?;
        context.activate_exec_pin("exec_out").await?;
        return Ok(());
    }

    async fn on_update(&self, node: &mut Node, board: &Board) {
        let _ = node.match_type("value", board, None, None);
    }
}
