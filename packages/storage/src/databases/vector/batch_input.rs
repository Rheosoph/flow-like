//! Arrow rows bound for a table: when a table takes a query result's or a read's batches as
//! they are instead of their JSON rows.
//!
//! The batches store the values their JSON rows would store.
//! - An existing table takes them where every column already has the table's type, or widens
//!   to it without changing a value. An integer column of another integer type goes when each
//!   of its values fits: `Int64` rows into a `UInt64` table when none is negative. A list of
//!   floats goes into a fixed-size `Float32` list rounded as its JSON row is.
//! - A new table gets each column's kind at full width: integers `Int64` (`UInt64` stays),
//!   floats `Float64`, text `Utf8`, bytes `Binary`, dates, times and decimals as such,
//!   timestamps in their unit and in UTC, and `vector` as the fixed-size `Float32` list its
//!   JSON rows would make.
//!
//! Geometry, maps, unions, durations, `Float16`, dictionaries of anything but text, and
//! floats that are not finite (their JSON rows hold null) go as JSON rows.

use std::collections::HashMap;
use std::sync::Arc;

use arrow::compute::{CastOptions, cast_with_options};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float32Type, Float64Type};
use arrow_array::{Array, ArrayRef, RecordBatch, new_null_array};
use arrow_schema::{DataType, Field, Fields, Schema, SchemaRef};
use flow_like_types::{Result, async_trait};

use crate::arrow_utils::LANCE_RESULT_COLUMNS;

/// A store that can write Arrow rows as they are.
#[async_trait]
pub trait InsertBatches: Send {
    /// Writes the rows of `batches` as they are and returns `true`, or returns `false`
    /// without writing when their JSON rows have to go instead.
    async fn insert_batches(&mut self, _batches: &[RecordBatch]) -> Result<bool> {
        Ok(false)
    }
}

/// `batches` as the existing table with `schema` stores them: in its column order, with its
/// types, and null in the columns the batches lack. `None` where a column is not the table's,
/// would change a value, or holds something only its JSON rows carry.
pub fn fit_to_table(batches: &[RecordBatch], schema: &SchemaRef) -> Option<Vec<RecordBatch>> {
    if schema.fields().iter().any(|field| holds_geometry(field)) {
        return None;
    }
    batches
        .iter()
        .map(|batch| fit_batch(batch, schema))
        .collect()
}

fn fit_batch(batch: &RecordBatch, schema: &SchemaRef) -> Option<RecordBatch> {
    let mut columns: HashMap<&str, &ArrayRef> = HashMap::new();
    for (field, column) in batch.schema_ref().fields().iter().zip(batch.columns()) {
        let name = field.name().as_str();
        if schema.field_with_name(name).is_err() {
            if LANCE_RESULT_COLUMNS.contains(&name) {
                continue;
            }
            return None;
        }
        if holds_geometry(field) || columns.insert(name, column).is_some() {
            return None;
        }
    }
    let columns = schema
        .fields()
        .iter()
        .map(|target| match columns.get(target.name().as_str()) {
            Some(column) => fit_column(column, target),
            None => target
                .is_nullable()
                .then(|| new_null_array(target.data_type(), batch.num_rows())),
        })
        .collect::<Option<Vec<_>>>()?;
    RecordBatch::try_new(schema.clone(), columns).ok()
}

fn fit_column(column: &ArrayRef, target: &Field) -> Option<ArrayRef> {
    if holds_non_finite(column.as_ref()) || (!target.is_nullable() && column.null_count() > 0) {
        return None;
    }
    let (from, to) = (column.data_type(), target.data_type());
    if from == to {
        return Some(column.clone());
    }
    if !widens(from, to) && !(from.is_integer() && to.is_integer()) {
        return None;
    }
    strict_cast(column, to)
}

/// A cast that fails where a value would not survive it, instead of making it null.
fn strict_cast(column: &ArrayRef, to: &DataType) -> Option<ArrayRef> {
    let options = CastOptions {
        safe: false,
        ..CastOptions::default()
    };
    cast_with_options(column, to, &options).ok()
}

/// Whether every value of `from` is the same value in `to`, as its JSON row renders it. A list
/// of floats goes into a fixed-size `Float32` list rounded as its JSON row is; a row of
/// another length fails the cast.
fn widens(from: &DataType, to: &DataType) -> bool {
    use DataType::*;
    match (from, to) {
        (Dictionary(_, values), to) => is_text(values) && is_text(to),
        (Int8, Int16 | Int32 | Int64)
        | (Int16, Int32 | Int64)
        | (Int32, Int64)
        | (UInt8, UInt16 | UInt32 | UInt64 | Int16 | Int32 | Int64)
        | (UInt16, UInt32 | UInt64 | Int32 | Int64)
        | (UInt32, UInt64 | Int64)
        | (Float32, Float64)
        | (Utf8 | LargeUtf8 | Utf8View, Utf8 | LargeUtf8)
        | (Binary | LargeBinary | BinaryView, Binary | LargeBinary) => true,
        (List(from) | LargeList(from) | FixedSizeList(from, _), FixedSizeList(to, _)) => {
            matches!(from.data_type(), Float32 | Float64) && to.data_type() == &Float32
        }
        _ => false,
    }
}

fn is_text(data_type: &DataType) -> bool {
    matches!(
        data_type,
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View
    )
}

/// `batches` as a new table stores them, or `None` where a column has no type such a table
/// takes, or holds something only its JSON rows carry.
pub fn for_new_table(batches: &[RecordBatch]) -> Option<Vec<RecordBatch>> {
    let schema = batches.first()?.schema();
    if batches
        .iter()
        .any(|batch| batch.schema_ref().fields() != schema.fields())
    {
        return None;
    }
    let mut names = std::collections::HashSet::new();
    let fields = schema
        .fields()
        .iter()
        .enumerate()
        .map(|(index, field)| {
            if !names.insert(field.name()) || holds_geometry(field) {
                return None;
            }
            let columns: Vec<&ArrayRef> = batches.iter().map(|batch| batch.column(index)).collect();
            new_table_field(field, &columns)
        })
        .collect::<Option<Vec<_>>>()?;
    let target = Arc::new(Schema::new(fields));
    batches
        .iter()
        .map(|batch| {
            let columns = batch
                .columns()
                .iter()
                .zip(target.fields())
                .map(|(column, field)| {
                    if holds_non_finite(column.as_ref()) {
                        return None;
                    }
                    strict_cast(column, field.data_type())
                })
                .collect::<Option<Vec<_>>>()?;
            RecordBatch::try_new(target.clone(), columns).ok()
        })
        .collect()
}

/// The column a new table makes of `field`, nullable where the rows hold a null, as their
/// JSON rows would make it.
fn new_table_field(field: &Field, columns: &[&ArrayRef]) -> Option<Field> {
    if field.name() == "vector" {
        return vector_field(field.data_type(), columns);
    }
    let nullable = columns.iter().any(|column| column.null_count() > 0);
    Some(Field::new(
        field.name(),
        new_table_type(field.data_type())?,
        nullable,
    ))
}

fn new_table_type(data_type: &DataType) -> Option<DataType> {
    use DataType::*;
    Some(match data_type {
        Boolean => Boolean,
        Int8 | Int16 | Int32 | Int64 | UInt8 | UInt16 | UInt32 => Int64,
        UInt64 => UInt64,
        Float32 | Float64 => Float64,
        Utf8 | LargeUtf8 | Utf8View => Utf8,
        Binary | LargeBinary | BinaryView | FixedSizeBinary(_) => Binary,
        Date32 => Date32,
        Date64 => Date64,
        Time32(unit) => Time32(*unit),
        Time64(unit) => Time64(*unit),
        Decimal32(precision, scale)
        | Decimal64(precision, scale)
        | Decimal128(precision, scale) => Decimal128(*precision, *scale),
        Timestamp(unit, Some(_)) => Timestamp(*unit, Some("UTC".into())),
        Timestamp(unit, None) => Timestamp(*unit, None),
        Dictionary(_, values) if is_text(values) => Utf8,
        List(child) | LargeList(child) => List(Arc::new(new_table_child(child)?)),
        FixedSizeList(child, size) => FixedSizeList(Arc::new(new_table_child(child)?), *size),
        Struct(fields) => Struct(
            fields
                .iter()
                .map(|field| new_table_child(field))
                .collect::<Option<Fields>>()?,
        ),
        _ => return None,
    })
}

fn new_table_child(field: &Field) -> Option<Field> {
    if holds_geometry(field) {
        return None;
    }
    Some(
        field
            .clone()
            .with_data_type(new_table_type(field.data_type())?),
    )
}

/// `vector` as its JSON rows would make it: a fixed-size `Float32` list as long as its first
/// non-empty row.
fn vector_field(data_type: &DataType, columns: &[&ArrayRef]) -> Option<Field> {
    let (DataType::List(child) | DataType::LargeList(child) | DataType::FixedSizeList(child, _)) =
        data_type
    else {
        return None;
    };
    if !(child.data_type().is_integer()
        || matches!(child.data_type(), DataType::Float32 | DataType::Float64))
    {
        return None;
    }
    let size = columns.iter().find_map(|column| first_list_len(column))?;
    Some(Field::new(
        "vector",
        DataType::FixedSizeList(Arc::new(Field::new("item", DataType::Float32, true)), size),
        true,
    ))
}

fn first_list_len(column: &ArrayRef) -> Option<i32> {
    let lengths: Vec<usize> = match column.data_type() {
        DataType::List(_) => column
            .as_list::<i32>()
            .iter()
            .flatten()
            .map(|row| row.len())
            .collect(),
        DataType::LargeList(_) => column
            .as_list::<i64>()
            .iter()
            .flatten()
            .map(|row| row.len())
            .collect(),
        DataType::FixedSizeList(_, size) => return (*size > 0).then_some(*size),
        _ => return None,
    };
    lengths
        .into_iter()
        .find(|len| *len > 0)
        .and_then(|len| i32::try_from(len).ok())
}

fn holds_geometry(field: &Field) -> bool {
    crate::geometry::is_geometry_field(field) || crate::geometry::contains_geometry_field(field)
}

/// Whether a float in `array` is NaN or infinite, which its JSON row renders as null. Values
/// behind nulls or outside a slice count too, so this may send rows as JSON needlessly, never
/// the other way round.
fn holds_non_finite(array: &dyn Array) -> bool {
    match array.data_type() {
        DataType::Float16 => true,
        DataType::Float32 => array
            .as_primitive::<Float32Type>()
            .iter()
            .flatten()
            .any(|value| !value.is_finite()),
        DataType::Float64 => array
            .as_primitive::<Float64Type>()
            .iter()
            .flatten()
            .any(|value| !value.is_finite()),
        DataType::List(_) => holds_non_finite(array.as_list::<i32>().values().as_ref()),
        DataType::LargeList(_) => holds_non_finite(array.as_list::<i64>().values().as_ref()),
        DataType::FixedSizeList(..) => {
            holds_non_finite(array.as_fixed_size_list().values().as_ref())
        }
        DataType::Struct(_) => array
            .as_struct()
            .columns()
            .iter()
            .any(|column| holds_non_finite(column.as_ref())),
        _ => false,
    }
}

#[cfg(test)]
#[path = "batch_input_tests.rs"]
mod tests;
