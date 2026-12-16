use flow_like::flow::cell::Cell;
use flow_like::flow::execution::inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin};
use std::sync::Arc;

/// The `inputs` read in order as `evaluate_pin_ref::<bool>` reads them, stopping at the first
/// one equal to `decisive`: the result is `decisive` then, and `!decisive` when none is.
pub(crate) struct BoolFold {
    inputs: Box<[InlinePin]>,
    output: InlinePin,
    decisive: bool,
}

impl BoolFold {
    pub(crate) fn bind(
        pins: &InlineBinder<'_>,
        inputs: &str,
        output: &str,
        decisive: bool,
    ) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(Self {
            inputs: pins.inputs(inputs)?,
            output: pins.output(output)?,
            decisive,
        }))
    }

    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let mut result = !self.decisive;
        for &pin in self.inputs.iter() {
            if io.read_bool(pin)? == self.decisive {
                result = self.decisive;
                break;
            }
        }
        let cell = Cell::Bool(result);
        io.accepts_cell(self.output, &cell).then_some(())?;
        io.write_cell(self.output, cell);
        Some(())
    }
}

impl InlineOp for BoolFold {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

/// `!input`, read as `evaluate_pin::<bool>` reads it.
pub(crate) struct BoolNotOp {
    input: InlinePin,
    output: InlinePin,
}

impl BoolNotOp {
    pub(crate) fn bind(
        pins: &InlineBinder<'_>,
        input: &str,
        output: &str,
    ) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(Self {
            input: pins.input(input)?,
            output: pins.output(output)?,
        }))
    }

    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let cell = Cell::Bool(!io.read_bool(self.input)?);
        io.accepts_cell(self.output, &cell).then_some(())?;
        io.write_cell(self.output, cell);
        Some(())
    }
}

impl InlineOp for BoolNotOp {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}
