use flow_like::flow::cell::Cell;
use flow_like::flow::execution::inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin};
use std::sync::Arc;

/// The `inputs` read in order as `evaluate_pin::<f64>` reads them, combined into one output.
/// An `op` that returns `None` leaves the case to the node's `run`.
pub(crate) struct FloatOp<const N: usize, F> {
    inputs: [InlinePin; N],
    output: InlinePin,
    op: F,
}

impl<const N: usize, F> FloatOp<N, F>
where
    F: Fn([f64; N]) -> Option<Cell> + Send + Sync + 'static,
{
    pub(crate) fn bind(
        pins: &InlineBinder<'_>,
        inputs: [&str; N],
        output: &str,
        op: F,
    ) -> Option<Arc<dyn InlineOp>> {
        let inputs = inputs
            .iter()
            .map(|name| pins.input(name))
            .collect::<Option<Vec<_>>>()?;
        Some(Arc::new(Self {
            inputs: inputs.try_into().ok()?,
            output: pins.output(output)?,
            op,
        }))
    }

    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let mut values = [0.0; N];
        for (value, pin) in values.iter_mut().zip(self.inputs) {
            *value = io.read_f64(pin)?;
        }
        let cell = (self.op)(values)?;
        io.accepts_cell(self.output, &cell).then_some(())?;
        io.write_cell(self.output, cell);
        Some(())
    }
}

impl<const N: usize, F> InlineOp for FloatOp<N, F>
where
    F: Fn([f64; N]) -> Option<Cell> + Send + Sync + 'static,
{
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}
