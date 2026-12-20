use flow_like::flow::cell::Cell;
use flow_like::flow::execution::inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin};
use std::sync::Arc;

/// `integer1` and `integer2` read as `evaluate_pin::<i64>` reads them, combined into one
/// output. An `op` that returns `None` leaves the case to the node's `run`.
pub(crate) struct IntBinary<F> {
    integer1: InlinePin,
    integer2: InlinePin,
    output: InlinePin,
    op: F,
}

impl<F> IntBinary<F>
where
    F: Fn(i64, i64) -> Option<Cell> + Send + Sync + 'static,
{
    pub(crate) fn bind(pins: &InlineBinder<'_>, output: &str, op: F) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(Self {
            integer1: pins.input("integer1")?,
            integer2: pins.input("integer2")?,
            output: pins.output(output)?,
            op,
        }))
    }

    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let cell = (self.op)(io.read_i64(self.integer1)?, io.read_i64(self.integer2)?)?;
        io.accepts_cell(self.output, &cell).then_some(())?;
        io.write_cell(self.output, cell);
        Some(())
    }
}

impl<F> InlineOp for IntBinary<F>
where
    F: Fn(i64, i64) -> Option<Cell> + Send + Sync + 'static,
{
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}
