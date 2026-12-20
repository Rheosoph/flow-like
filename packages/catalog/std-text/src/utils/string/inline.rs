use flow_like::flow::execution::inline::{Inline, InlineBinder, InlineIo, InlineOp, InlinePin};
use flow_like_types::Value;
use std::sync::Arc;

fn read_str(io: &InlineIo<'_>, pin: InlinePin) -> Option<String> {
    io.read_cell(pin)?.as_str().map(str::to_string)
}

fn write_value(io: &mut InlineIo<'_>, pin: InlinePin, value: Value) -> Option<()> {
    let value = Arc::new(value);
    io.accepts(pin, &value).then_some(())?;
    io.write(pin, value);
    Some(())
}

/// Whether the `inputs`, read in order as `evaluate_pin_ref::<String>` reads them, are all
/// equal, stopping at the first that differs. `unequal` writes the negation.
pub(crate) struct StringCompare {
    inputs: Box<[InlinePin]>,
    ignore_case: InlinePin,
    output: InlinePin,
    unequal: bool,
}

impl StringCompare {
    pub(crate) fn bind(
        pins: &InlineBinder<'_>,
        output: &str,
        unequal: bool,
    ) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(Self {
            inputs: pins.inputs("string")?,
            ignore_case: pins.input("ignore_case")?,
            output: pins.output(output)?,
            unequal,
        }))
    }

    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let ignore_case = io.read_bool(self.ignore_case)?;
        let mut equal = true;
        let mut first: Option<String> = None;
        for &pin in self.inputs.iter() {
            let text = read_str(io, pin)?;
            let text = if ignore_case {
                text.to_lowercase()
            } else {
                text
            };
            match &first {
                Some(first) if first != &text => {
                    equal = false;
                    break;
                }
                Some(_) => {}
                None => first = Some(text),
            }
        }
        write_value(io, self.output, Value::Bool(equal != self.unequal))
    }
}

impl InlineOp for StringCompare {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

/// The `inputs`, read in order as `evaluate_pin_ref::<String>` reads them, appended.
pub(crate) struct StringConcat {
    inputs: Box<[InlinePin]>,
    output: InlinePin,
}

impl StringConcat {
    pub(crate) fn bind(
        pins: &InlineBinder<'_>,
        inputs: &str,
        output: &str,
    ) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(Self {
            inputs: pins.inputs(inputs)?,
            output: pins.output(output)?,
        }))
    }

    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let mut concatenated = String::new();
        for &pin in self.inputs.iter() {
            concatenated.push_str(io.read_cell(pin)?.as_str()?);
        }
        write_value(io, self.output, Value::String(concatenated))
    }
}

impl InlineOp for StringConcat {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

/// `trim` applied to the input, read as `evaluate_pin::<String>` reads it.
pub(crate) struct StringTrim {
    input: InlinePin,
    output: InlinePin,
}

impl StringTrim {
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
        let trimmed = io.read_cell(self.input)?.as_str()?.trim().to_string();
        write_value(io, self.output, Value::String(trimmed))
    }
}

impl InlineOp for StringTrim {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}

/// Plain substring replacement. A regex pattern goes through `run`.
pub(crate) struct StringReplace {
    string: InlinePin,
    pattern: InlinePin,
    replacement: InlinePin,
    is_regex: InlinePin,
    output: InlinePin,
}

impl StringReplace {
    pub(crate) fn bind(pins: &InlineBinder<'_>) -> Option<Arc<dyn InlineOp>> {
        Some(Arc::new(Self {
            string: pins.input("string")?,
            pattern: pins.input("pattern")?,
            replacement: pins.input("replacement")?,
            is_regex: pins.input("is_regex")?,
            output: pins.output("new_string")?,
        }))
    }

    fn apply(&self, io: &mut InlineIo<'_>) -> Option<()> {
        let string = read_str(io, self.string)?;
        let pattern = read_str(io, self.pattern)?;
        let replacement = read_str(io, self.replacement)?;
        if io.read_bool(self.is_regex)? {
            return None;
        }
        write_value(
            io,
            self.output,
            Value::String(string.replace(&pattern, &replacement)),
        )
    }
}

impl InlineOp for StringReplace {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline {
        self.apply(io).into()
    }
}
