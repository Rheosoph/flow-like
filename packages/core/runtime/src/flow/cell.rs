//! Run-time values in the form their producer wrote them.
//!
//! JSON writers store [`Cell::Json`] untouched. Typed writers store numbers, strings, float
//! arrays or tables without building JSON. Every cell has exactly one JSON view, the JSON
//! its producer writes today, so a reader of JSON cannot tell which form was stored:
//! [`Cell::to_json`] builds it and [`Serialize`] writes it without building it.

use flow_like_types::json::{Map, Number};
use flow_like_types::{Bytes, Value};
use indexmap::IndexMap;
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use std::any::Any;
use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

pub type CellMap = IndexMap<Arc<str>, Cell>;

/// Rows held in a columnar form, with the JSON rendering of the node that produced them.
pub trait TableCell: Send + Sync + fmt::Debug {
    /// The rows exactly as the producing node renders them as JSON. Rendering must not fail:
    /// a producer whose rendering can fail checks it before it writes the table.
    fn to_json(&self) -> Value;

    /// When the JSON view is an array with one element per row, its length.
    fn rows(&self) -> Option<usize>;

    /// Element `index` of that array, exactly as `to_json` renders it, without rendering the
    /// other rows.
    fn row(&self, index: usize) -> Option<Value>;

    /// Elements `index..` up to an end the producer picks, each exactly as `row` renders it.
    /// Empty when `index` is past the last row. A reader walking the rows renders them a
    /// chunk at a time, which costs a columnar producer far less than one row at a time.
    fn rows_from(&self, index: usize) -> Vec<Value> {
        self.row(index).into_iter().collect()
    }

    fn as_any(&self) -> &dyn Any;
}

/// An array's elements, taken one at a time: JSON elements moved out, table rows rendered a
/// chunk at a time as they are reached instead of all at once.
pub enum ArrayItems {
    Json(Vec<Value>),
    Rows(TableRows),
}

pub struct TableRows {
    table: Arc<dyn TableCell>,
    start: usize,
    chunk: Vec<Option<Value>>,
}

impl ArrayItems {
    pub fn rows(table: Arc<dyn TableCell>) -> Self {
        ArrayItems::Rows(TableRows {
            table,
            start: 0,
            chunk: Vec::new(),
        })
    }

    pub fn len(&self) -> usize {
        match self {
            ArrayItems::Json(items) => items.len(),
            ArrayItems::Rows(rows) => rows.table.rows().unwrap_or(0),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Element `index`. A JSON element is moved out, so take each element once.
    pub fn take(&mut self, index: usize) -> Option<Value> {
        match self {
            ArrayItems::Json(items) => items.get_mut(index).map(std::mem::take),
            ArrayItems::Rows(rows) => rows.take(index),
        }
    }

    /// The elements as a JSON array: table rows rendered, JSON elements already taken as
    /// `null`.
    pub fn to_json(&self) -> Value {
        match self {
            ArrayItems::Json(items) => Value::Array(items.clone()),
            ArrayItems::Rows(rows) => {
                let len = self.len();
                let mut items = Vec::with_capacity(len);
                while items.len() < len {
                    let chunk = rows.table.rows_from(items.len());
                    if chunk.is_empty() {
                        break;
                    }
                    items.extend(chunk);
                }
                Value::Array(items)
            }
        }
    }

    /// Elements `start..start + size` that exist, each taken as [`Self::take`] takes it.
    pub fn take_chunk(&mut self, start: usize, size: usize) -> Vec<Value> {
        let end = start.saturating_add(size).min(self.len());
        (start..end)
            .map(|index| self.take(index).unwrap_or(Value::Null))
            .collect()
    }
}

impl TableRows {
    fn take(&mut self, index: usize) -> Option<Value> {
        let cached = index
            .checked_sub(self.start)
            .and_then(|offset| self.chunk.get_mut(offset))
            .and_then(Option::take);
        if cached.is_some() {
            return cached;
        }
        let mut chunk = self.table.rows_from(index).into_iter().map(Some);
        let first = chunk.next().flatten();
        self.start = index + 1;
        self.chunk = chunk.collect();
        first
    }
}

#[derive(Clone, Debug)]
pub enum Cell {
    Null,
    Bool(bool),
    I64(i64),
    /// An integer above `i64::MAX`, which JSON keeps unsigned.
    U64(u64),
    /// A float; NaN and infinity have the JSON view `null`, as `json!` gives them.
    F64(f64),
    Str(Arc<str>),
    /// Only from producers that hold `f32`: JSON numbers are `f64` and never narrow to this.
    F32s(Arc<Vec<f32>>),
    F64s(Arc<Vec<f64>>),
    I64s(Arc<Vec<i64>>),
    /// A byte buffer; its JSON view is the array of byte values `json!(bytes)` gives.
    Bytes(Arc<Bytes>),
    List(Arc<Vec<Cell>>),
    Map(Arc<CellMap>),
    Table(Arc<dyn TableCell>),
    /// What a JSON writer wrote, untouched.
    Json(Arc<Value>),
}

impl Cell {
    /// The JSON view, shared with the cell when the cell is JSON.
    pub fn json_view(&self) -> Arc<Value> {
        match self {
            Cell::Json(value) => value.clone(),
            typed => Arc::new(typed.to_json()),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Cell::Null => Value::Null,
            Cell::Bool(value) => Value::Bool(*value),
            Cell::I64(value) => Value::from(*value),
            Cell::U64(value) => Value::from(*value),
            Cell::F64(value) => Value::from(*value),
            Cell::Str(value) => Value::String(value.to_string()),
            Cell::F32s(values) => values.iter().map(|&value| Value::from(value)).collect(),
            Cell::F64s(values) => values.iter().map(|&value| Value::from(value)).collect(),
            Cell::I64s(values) => values.iter().map(|&value| Value::from(value)).collect(),
            Cell::Bytes(bytes) => bytes.iter().map(|&byte| Value::from(byte)).collect(),
            Cell::List(items) => items.iter().map(Cell::to_json).collect(),
            Cell::Map(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.to_json()))
                    .collect::<Map<String, Value>>(),
            ),
            Cell::Table(table) => table.to_json(),
            Cell::Json(value) => value.as_ref().clone(),
        }
    }

    pub fn into_json(self) -> Value {
        match self {
            Cell::Json(value) => Arc::unwrap_or_clone(value),
            typed => typed.to_json(),
        }
    }

    /// `value` as typed cells, whose JSON view is `value` again: objects become maps,
    /// non-empty arrays of integers or of floats become typed arrays.
    pub fn from_json_typed(value: &Value) -> Cell {
        match value {
            Value::Null => Cell::Null,
            Value::Bool(value) => Cell::Bool(*value),
            Value::Number(number) => number_cell(number),
            Value::String(value) => Cell::Str(Arc::from(value.as_str())),
            Value::Array(items) => array_cell(items),
            Value::Object(fields) => Cell::Map(Arc::new(
                fields
                    .iter()
                    .map(|(key, value)| (Arc::from(key.as_str()), Cell::from_json_typed(value)))
                    .collect(),
            )),
        }
    }

    /// `value` as written, with null, booleans and numbers held typed so they cost no
    /// allocation.
    pub fn from_json_scalar(value: Value) -> Cell {
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) => Cell::from_json_typed(&value),
            other => Cell::Json(Arc::new(other)),
        }
    }

    /// A string's text, or another scalar's JSON as `Value`'s `Display` writes it. `None` for
    /// arrays, objects and tables.
    pub fn scalar_text(&self) -> Option<Cow<'_, str>> {
        match self {
            Cell::Str(text) => Some(Cow::Borrowed(text)),
            Cell::Json(value) => match value.as_ref() {
                Value::String(text) => Some(Cow::Borrowed(text)),
                Value::Array(_) | Value::Object(_) => None,
                scalar => Some(Cow::Owned(scalar.to_string())),
            },
            Cell::Null | Cell::Bool(_) | Cell::I64(_) | Cell::U64(_) | Cell::F64(_) => {
                flow_like_types::json::to_string(self).ok().map(Cow::Owned)
            }
            _ => None,
        }
    }

    /// The length of the JSON view where it is an array, read without building it.
    pub fn array_len(&self) -> Option<usize> {
        match self {
            Cell::F32s(values) => Some(values.len()),
            Cell::F64s(values) => Some(values.len()),
            Cell::I64s(values) => Some(values.len()),
            Cell::Bytes(bytes) => Some(bytes.len()),
            Cell::List(items) => Some(items.len()),
            Cell::Table(table) => table.rows(),
            Cell::Json(value) => value.as_array().map(Vec::len),
            _ => None,
        }
    }

    /// Element `index` of the JSON view where it is an array, read without building the rest.
    pub fn array_item(&self, index: usize) -> Option<Cell> {
        match self {
            Cell::F32s(values) => values.get(index).map(|&value| Cell::F64(f64::from(value))),
            Cell::F64s(values) => values.get(index).copied().map(Cell::F64),
            Cell::I64s(values) => values.get(index).copied().map(Cell::I64),
            Cell::Bytes(bytes) => bytes.get(index).map(|&byte| Cell::I64(i64::from(byte))),
            Cell::List(items) => items.get(index).cloned(),
            Cell::Table(table) => table.row(index).map(Cell::from),
            Cell::Json(value) => value
                .as_array()?
                .get(index)
                .cloned()
                .map(Cell::from_json_scalar),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        match self {
            Cell::Null => true,
            Cell::F64(value) => !value.is_finite(),
            Cell::Json(value) => value.is_null(),
            _ => false,
        }
    }

    /// As [`Value::as_bool`] on the JSON view.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Cell::Bool(value) => Some(*value),
            Cell::Json(value) => value.as_bool(),
            _ => None,
        }
    }

    /// As [`Value::as_i64`] on the JSON view.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Cell::I64(value) => Some(*value),
            Cell::U64(value) => i64::try_from(*value).ok(),
            Cell::Json(value) => value.as_i64(),
            _ => None,
        }
    }

    /// As [`Value::as_u64`] on the JSON view.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Cell::I64(value) => u64::try_from(*value).ok(),
            Cell::U64(value) => Some(*value),
            Cell::Json(value) => value.as_u64(),
            _ => None,
        }
    }

    /// As [`Value::as_f64`] on the JSON view.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Cell::I64(value) => Some(*value as f64),
            Cell::U64(value) => Some(*value as f64),
            Cell::F64(value) => value.is_finite().then_some(*value),
            Cell::Json(value) => value.as_f64(),
            _ => None,
        }
    }

    /// As [`Value::as_str`] on the JSON view.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Cell::Str(value) => Some(value.as_ref()),
            Cell::Json(value) => value.as_str(),
            _ => None,
        }
    }

    /// What `from_value::<Vec<f64>>` reads from the JSON view, or `None` where it fails.
    pub fn f64s(&self) -> Option<Cow<'_, [f64]>> {
        match self {
            Cell::F64s(values) => values
                .iter()
                .all(|value| value.is_finite())
                .then_some(Cow::Borrowed(values.as_slice())),
            Cell::F32s(values) => values
                .iter()
                .map(|&value| value.is_finite().then_some(f64::from(value)))
                .collect::<Option<Vec<_>>>()
                .map(Cow::Owned),
            Cell::I64s(values) => Some(Cow::Owned(
                values.iter().map(|&value| value as f64).collect(),
            )),
            Cell::Bytes(bytes) => Some(Cow::Owned(
                bytes.iter().map(|&byte| f64::from(byte)).collect(),
            )),
            Cell::List(items) => items
                .iter()
                .map(Cell::as_f64)
                .collect::<Option<Vec<_>>>()
                .map(Cow::Owned),
            Cell::Json(value) => value
                .as_array()?
                .iter()
                .map(Value::as_f64)
                .collect::<Option<Vec<_>>>()
                .map(Cow::Owned),
            _ => None,
        }
    }

    /// What `from_value::<Vec<f32>>` reads from the JSON view, or `None` where it fails.
    pub fn f32s(&self) -> Option<Cow<'_, [f32]>> {
        match self {
            Cell::F32s(values) => values
                .iter()
                .all(|value| value.is_finite())
                .then_some(Cow::Borrowed(values.as_slice())),
            Cell::F64s(values) => values
                .iter()
                .map(|&value| value.is_finite().then_some(value as f32))
                .collect::<Option<Vec<_>>>()
                .map(Cow::Owned),
            Cell::I64s(values) => Some(Cow::Owned(
                values.iter().map(|&value| value as f32).collect(),
            )),
            Cell::Bytes(bytes) => Some(Cow::Owned(
                bytes.iter().map(|&byte| f32::from(byte)).collect(),
            )),
            Cell::List(items) => items
                .iter()
                .map(cell_f32)
                .collect::<Option<Vec<_>>>()
                .map(Cow::Owned),
            Cell::Json(value) => value
                .as_array()?
                .iter()
                .map(|item| match item {
                    Value::Number(number) => number_f32(number),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .map(Cow::Owned),
            _ => None,
        }
    }
}

fn number_cell(number: &Number) -> Cell {
    if let Some(value) = number.as_i64() {
        Cell::I64(value)
    } else if let Some(value) = number.as_u64() {
        Cell::U64(value)
    } else {
        number.as_f64().map_or(Cell::Null, Cell::F64)
    }
}

fn array_cell(items: &[Value]) -> Cell {
    if !items.is_empty() {
        let ints = items
            .iter()
            .map(|item| item.as_number().and_then(Number::as_i64))
            .collect::<Option<Vec<_>>>();
        if let Some(ints) = ints {
            return Cell::I64s(Arc::new(ints));
        }
        let floats = items
            .iter()
            .map(|item| item.as_number().filter(|number| number.is_f64())?.as_f64())
            .collect::<Option<Vec<_>>>();
        if let Some(floats) = floats {
            return Cell::F64s(Arc::new(floats));
        }
    }
    Cell::List(Arc::new(items.iter().map(Cell::from_json_typed).collect()))
}

/// An `f32` as serde reads it from a JSON number: integers cast directly, floats narrowed.
fn number_f32(number: &Number) -> Option<f32> {
    if let Some(value) = number.as_u64() {
        Some(value as f32)
    } else if let Some(value) = number.as_i64() {
        Some(value as f32)
    } else {
        number.as_f64().map(|value| value as f32)
    }
}

fn cell_f32(cell: &Cell) -> Option<f32> {
    match cell {
        Cell::I64(value) => Some(*value as f32),
        Cell::U64(value) => Some(*value as f32),
        Cell::F64(value) => value.is_finite().then_some(*value as f32),
        Cell::Json(value) => number_f32(value.as_number()?),
        _ => None,
    }
}

impl From<Value> for Cell {
    fn from(value: Value) -> Self {
        Cell::Json(Arc::new(value))
    }
}

impl From<Arc<Value>> for Cell {
    fn from(value: Arc<Value>) -> Self {
        Cell::Json(value)
    }
}

macro_rules! typed_from {
    ($($source:ty => $variant:ident $(($wrap:path))?),* $(,)?) => {
        $(impl From<$source> for Cell {
            fn from(value: $source) -> Self {
                Cell::$variant($($wrap)?(value))
            }
        })*
    };
}

typed_from! {
    bool => Bool,
    i64 => I64,
    f64 => F64,
    Vec<f32> => F32s(Arc::new),
    Vec<f64> => F64s(Arc::new),
    Vec<i64> => I64s(Arc::new),
    Bytes => Bytes(Arc::new),
}

impl PartialEq for Cell {
    /// Equal when the JSON views are.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Cell::Json(left), Cell::Json(right)) => left == right,
            (Cell::Str(left), Cell::Str(right)) => left == right,
            (Cell::Bool(left), Cell::Bool(right)) => left == right,
            (Cell::I64(left), Cell::I64(right)) => left == right,
            (Cell::Bytes(left), Cell::Bytes(right)) => left == right,
            _ => self.to_json() == other.to_json(),
        }
    }
}

/// A float element as [`Value::from`] makes it: non-finite values are `null`.
struct JsonFloat(f64);

impl Serialize for JsonFloat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.is_finite() {
            serializer.serialize_f64(self.0)
        } else {
            serializer.serialize_unit()
        }
    }
}

/// An integer element as `Number` serializes it: non-negative values are unsigned.
struct JsonInt(i64);

impl Serialize for JsonInt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match u64::try_from(self.0) {
            Ok(value) => serializer.serialize_u64(value),
            Err(_) => serializer.serialize_i64(self.0),
        }
    }
}

fn serialize_elements<S, T, I>(serializer: S, len: usize, items: I) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    T: Serialize,
    I: IntoIterator<Item = T>,
{
    let mut seq = serializer.serialize_seq(Some(len))?;
    for item in items {
        seq.serialize_element(&item)?;
    }
    seq.end()
}

impl Serialize for Cell {
    /// Writes the JSON view, call for call as [`Value`] would write it.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Cell::Null => serializer.serialize_unit(),
            Cell::Bool(value) => serializer.serialize_bool(*value),
            Cell::I64(value) => JsonInt(*value).serialize(serializer),
            Cell::U64(value) => serializer.serialize_u64(*value),
            Cell::F64(value) => JsonFloat(*value).serialize(serializer),
            Cell::Str(value) => serializer.serialize_str(value),
            Cell::F32s(values) => serialize_elements(
                serializer,
                values.len(),
                values.iter().map(|&value| JsonFloat(f64::from(value))),
            ),
            Cell::F64s(values) => serialize_elements(
                serializer,
                values.len(),
                values.iter().map(|&value| JsonFloat(value)),
            ),
            Cell::I64s(values) => serialize_elements(
                serializer,
                values.len(),
                values.iter().map(|&value| JsonInt(value)),
            ),
            Cell::Bytes(bytes) => serialize_elements(
                serializer,
                bytes.len(),
                bytes.iter().map(|&byte| u64::from(byte)),
            ),
            Cell::List(items) => serialize_elements(serializer, items.len(), items.iter()),
            Cell::Map(fields) => {
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                for (key, value) in fields.iter() {
                    map.serialize_entry(key.as_ref(), value)?;
                }
                map.end()
            }
            Cell::Table(table) => table.to_json().serialize(serializer),
            Cell::Json(value) => value.serialize(serializer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::json::{from_value, json, to_string, to_value};
    use proptest::prelude::*;

    fn finite_f64() -> impl Strategy<Value = f64> {
        prop_oneof![
            any::<f64>().prop_filter("finite", |value| value.is_finite()),
            prop::sample::select(vec![0.0, -0.0, 1.0, -1.5, 5e-324, f64::MAX, f64::MIN]),
        ]
    }

    fn any_f64() -> impl Strategy<Value = f64> {
        prop_oneof![
            finite_f64(),
            prop::sample::select(vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY]),
        ]
    }

    fn any_f32() -> impl Strategy<Value = f32> {
        prop_oneof![
            any::<f32>(),
            prop::sample::select(vec![0.1, -0.0, f32::MAX, f32::NAN, f32::INFINITY]),
        ]
    }

    fn any_i64() -> impl Strategy<Value = i64> {
        prop_oneof![
            any::<i64>(),
            prop::sample::select(vec![0, -1, 1, i64::MAX, i64::MIN, 1 << 24, (1 << 24) + 1]),
        ]
    }

    fn json_value() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any_i64().prop_map(Value::from),
            any::<u64>().prop_map(Value::from),
            finite_f64().prop_map(Value::from),
            "[a-z ]{0,6}".prop_map(Value::from),
        ];
        leaf.prop_recursive(4, 64, 8, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
                prop::collection::vec(("[a-c]{1,2}", inner), 0..6)
                    .prop_map(|entries| Value::Object(entries.into_iter().collect())),
                prop::collection::vec(any_i64(), 1..6).prop_map(|values| json!(values)),
                prop::collection::vec(finite_f64(), 1..6).prop_map(|values| json!(values)),
            ]
        })
    }

    fn assert_view(cell: &Cell, expected: &Value) {
        assert_eq!(&cell.to_json(), expected);
        assert_eq!(cell.json_view().as_ref(), expected);
        assert_eq!(to_string(cell).unwrap(), to_string(expected).unwrap());
        assert_eq!(&to_value(cell).unwrap(), expected);
    }

    fn assert_accessors(cell: &Cell, view: &Value) {
        assert_eq!(cell.is_null(), view.is_null());
        assert_eq!(cell.as_bool(), view.as_bool());
        assert_eq!(cell.as_i64(), view.as_i64());
        assert_eq!(cell.as_u64(), view.as_u64());
        assert_eq!(cell.as_f64(), view.as_f64());
        assert_eq!(cell.as_str(), view.as_str());
        let f64s = from_value::<Vec<f64>>(view.clone()).ok();
        assert_eq!(cell.f64s().map(|values| values.into_owned()), f64s);
        let f32s = from_value::<Vec<f32>>(view.clone()).ok();
        assert_eq!(cell.f32s().map(|values| values.into_owned()), f32s);
    }

    #[test]
    fn a_cell_is_three_words() {
        assert_eq!(std::mem::size_of::<Cell>(), 24);
    }

    #[test]
    fn maps_keep_their_order() {
        let value = json!({"zeta": 1, "alpha": [1, 2], "mid": {"b": 1.5, "a": null}});
        let cell = Cell::from_json_typed(&value);
        assert_view(&cell, &value);
        assert_eq!(
            to_string(&cell).unwrap(),
            r#"{"zeta":1,"alpha":[1,2],"mid":{"b":1.5,"a":null}}"#
        );
    }

    #[test]
    fn arrays_take_the_narrowest_exact_form() {
        let typed = |value: Value| Cell::from_json_typed(&value);
        assert!(matches!(typed(json!([1, -2, 3])), Cell::I64s(_)));
        assert!(matches!(typed(json!([1.5, 2.0])), Cell::F64s(_)));
        assert!(matches!(typed(json!([1, 2.5])), Cell::List(_)));
        assert!(matches!(typed(json!([u64::MAX, 1])), Cell::List(_)));
        assert!(matches!(typed(json!([])), Cell::List(_)));
        assert!(matches!(typed(json!(u64::MAX)), Cell::U64(_)));
    }

    proptest! {
        #[test]
        fn typed_json_round_trips_exactly(value in json_value()) {
            let typed = Cell::from_json_typed(&value);
            assert_view(&typed, &value);
            assert_view(&Cell::from(value.clone()), &value);
            prop_assert!(typed == Cell::from(value.clone()));
        }

        #[test]
        fn accessors_read_what_serde_reads(value in json_value()) {
            assert_accessors(&Cell::from_json_typed(&value), &value);
            assert_accessors(&Cell::from(value.clone()), &value);
        }

        #[test]
        fn typed_producers_match_json_macro(
            f32s in prop::collection::vec(any_f32(), 0..6),
            f64s in prop::collection::vec(any_f64(), 0..6),
            i64s in prop::collection::vec(any_i64(), 0..6),
            bytes in prop::collection::vec(any::<u8>(), 0..6),
            float in any_f64(),
            int in any_i64(),
            unsigned in any::<u64>(),
        ) {
            let cases = [
                (Cell::F32s(Arc::new(f32s.clone())), json!(f32s)),
                (Cell::F64s(Arc::new(f64s.clone())), json!(f64s)),
                (Cell::I64s(Arc::new(i64s.clone())), json!(i64s)),
                (Cell::from(Bytes::from(bytes.clone())), json!(bytes)),
                (Cell::F64(float), json!(float)),
                (Cell::I64(int), json!(int)),
                (Cell::U64(unsigned), json!(unsigned)),
                (Cell::Str(Arc::from("text")), json!("text")),
                (
                    Cell::List(Arc::new(vec![Cell::F64(float), Cell::F32s(Arc::new(f32s.clone()))])),
                    json!([float, f32s]),
                ),
            ];
            for (cell, expected) in cases {
                assert_view(&cell, &expected);
                assert_accessors(&cell, &expected);
            }
        }

        #[test]
        fn a_byte_cell_reads_as_its_json_array(bytes in prop::collection::vec(any::<u8>(), 0..40)) {
            let cell = Cell::from(Bytes::from(bytes.clone()));
            let json = Cell::from(json!(bytes));
            prop_assert_eq!(cell.array_len(), json.array_len());
            for index in 0..=bytes.len() {
                prop_assert_eq!(cell.array_item(index), json.array_item(index));
            }
            prop_assert!(cell == json);
            prop_assert!(cell == Cell::from(Bytes::from(bytes)));
        }
    }

    #[derive(Debug)]
    struct Rows(Value);

    impl TableCell for Rows {
        fn to_json(&self) -> Value {
            self.0.clone()
        }

        fn rows(&self) -> Option<usize> {
            self.0.as_array().map(Vec::len)
        }

        fn row(&self, index: usize) -> Option<Value> {
            self.0.as_array()?.get(index).cloned()
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[test]
    fn a_table_renders_its_producers_json() {
        let rows = json!([{"id": 1, "day": "2026-12-13"}, {"id": 2, "day": null}]);
        let cell = Cell::Table(Arc::new(Rows(rows.clone())));
        assert_view(&cell, &rows);
        let Cell::Table(table) = &cell else {
            unreachable!()
        };
        assert_eq!(table.rows(), Some(2));
        assert!(table.as_any().downcast_ref::<Rows>().is_some());
        assert_eq!(cell.array_len(), Some(2));
        for index in 0..3 {
            assert_eq!(
                cell.array_item(index).map(|item| item.to_json()),
                rows.get(index).cloned()
            );
        }
    }

    #[derive(Debug)]
    struct Chunked {
        rows: Value,
        size: usize,
        renders: std::sync::atomic::AtomicUsize,
    }

    impl TableCell for Chunked {
        fn to_json(&self) -> Value {
            self.rows.clone()
        }

        fn rows(&self) -> Option<usize> {
            self.rows.as_array().map(Vec::len)
        }

        fn row(&self, index: usize) -> Option<Value> {
            self.rows.as_array()?.get(index).cloned()
        }

        fn rows_from(&self, index: usize) -> Vec<Value> {
            self.renders
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let rows = self.rows.as_array().map(Vec::as_slice).unwrap_or_default();
            let start = index.min(rows.len());
            let end = (index - index % self.size + self.size).min(rows.len());
            rows[start..end.max(start)].to_vec()
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    fn chunked(count: usize, size: usize) -> Arc<Chunked> {
        let rows = (0..count).map(|id| json!({ "id": id })).collect();
        Arc::new(Chunked {
            rows: Value::Array(rows),
            size,
            renders: Default::default(),
        })
    }

    #[test]
    fn walking_table_rows_renders_a_chunk_at_a_time() {
        let table = chunked(10, 4);
        let mut items = ArrayItems::rows(table.clone());
        assert_eq!(items.len(), 10);
        let walked: Vec<Value> = (0..items.len())
            .map(|index| items.take(index).unwrap())
            .collect();
        assert_eq!(Value::Array(walked), table.rows);
        assert_eq!(table.renders.load(std::sync::atomic::Ordering::Relaxed), 3);
        assert_eq!(items.take(10), None);
    }

    #[test]
    fn table_rows_taken_out_of_order_or_twice_are_still_the_rows() {
        let table = chunked(10, 4);
        let mut items = ArrayItems::rows(table.clone());
        for index in [5, 2, 2, 9, 6, 6, 0, 7] {
            assert_eq!(items.take(index), table.row(index), "row {index}");
        }
    }

    #[test]
    fn chunks_hold_what_exists_in_both_forms() {
        let rows = chunked(7, 3).rows.clone();
        let mut json = ArrayItems::Json(rows.as_array().unwrap().clone());
        let mut table = ArrayItems::rows(chunked(7, 3));
        for items in [&mut json, &mut table] {
            let batches: Vec<Value> = (0..items.len().div_ceil(3))
                .map(|batch| Value::Array(items.take_chunk(batch * 3, 3)))
                .collect();
            assert_eq!(
                batches,
                vec![
                    json!([{"id": 0}, {"id": 1}, {"id": 2}]),
                    json!([{"id": 3}, {"id": 4}, {"id": 5}]),
                    json!([{"id": 6}]),
                ]
            );
            assert!(items.take_chunk(7, 3).is_empty());
        }
    }

    proptest! {
        #[test]
        fn array_reads_match_the_json_view(value in json_value(), index in 0usize..6) {
            let typed = Cell::from_json_typed(&value);
            let floats = value
                .as_array()
                .and_then(|items| items.iter().map(|item| item.as_f64().map(|x| x as f32)).collect::<Option<Vec<_>>>())
                .map(|items| Cell::F32s(Arc::new(items)));
            for cell in [Some(typed), Some(Cell::from(value.clone())), floats].into_iter().flatten() {
                let view = cell.to_json();
                prop_assert_eq!(cell.array_len(), view.as_array().map(Vec::len));
                prop_assert_eq!(
                    cell.array_item(index).map(|item| item.to_json()),
                    view.as_array().and_then(|items| items.get(index).cloned())
                );
            }
        }
    }
}
