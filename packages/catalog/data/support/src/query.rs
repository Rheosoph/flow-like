#[cfg(feature = "execute")]
use crate::data::excel::CSVTable;
use flow_like_types::Value;
#[cfg(feature = "execute")]
use flow_like_types::json::json;
use std::collections::HashMap;

/// A row-oriented representation of query results for easy iteration.
pub type QueryRow = HashMap<String, Value>;

/// Rejects a result whose column names collide.
///
/// A [`QueryRow`] is keyed by column name, so two columns sharing one — `SELECT t.id, u.id` across
/// a join — leave a single entry and drop the earlier column with no error anywhere. DataFusion
/// de-duplicates output names only inside UNION, so every other multi-table shape can produce the
/// collision. The comparison is exact because that is what the row map itself compares: DataFusion
/// has already normalized the identifiers, and a quoted `"ID"` really is a separate column.
pub fn ensure_unique_columns(headers: &[String]) -> flow_like_types::Result<()> {
    let mut seen = std::collections::HashSet::with_capacity(headers.len());
    for header in headers {
        if !seen.insert(header.as_str()) {
            return Err(flow_like_types::anyhow!(
                "The query returns more than one column named '{header}', but a row object holds one value per name, so all but the last would be dropped. Alias them apart, e.g. SELECT t.{header} AS t_{header}, u.{header} AS u_{header}."
            ));
        }
    }
    Ok(())
}

#[cfg(feature = "execute")]
fn ensure_consistent_batches(
    batches: &[flow_like_storage::datafusion::arrow::record_batch::RecordBatch],
) -> flow_like_types::Result<()> {
    if let Some(first) = batches.first() {
        for (index, batch) in batches.iter().enumerate().skip(1) {
            if batch.schema() != first.schema() {
                return Err(flow_like_types::anyhow!(
                    "Query result batch {index} has a different schema"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "execute")]
fn batches_to_value_rows(
    batches: &[flow_like_storage::datafusion::arrow::record_batch::RecordBatch],
) -> flow_like_types::Result<(Vec<String>, Vec<Vec<Value>>)> {
    let Some(first) = batches.first() else {
        return Ok((vec![], vec![]));
    };

    ensure_consistent_batches(batches)?;
    let schema = first.schema();
    let headers: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    let mut rows: Vec<Vec<Value>> =
        Vec::with_capacity(batches.iter().map(|batch| batch.num_rows()).sum());

    for batch in batches {
        let columns = batch_columns(batch);
        for row_idx in 0..batch.num_rows() {
            rows.push(row_values(&columns, row_idx)?);
        }
    }

    Ok((headers, rows))
}

/// A batch's columns, each with its field where the column holds geometry.
#[cfg(feature = "execute")]
fn batch_columns(
    batch: &flow_like_storage::datafusion::arrow::record_batch::RecordBatch,
) -> Vec<(
    &dyn flow_like_storage::datafusion::arrow::array::Array,
    Option<&flow_like_storage::arrow_schema::Field>,
)> {
    batch
        .columns()
        .iter()
        .zip(batch.schema_ref().fields().iter())
        .map(|(column, field)| {
            let geometry =
                flow_like_storage::geometry::is_geometry_field(field).then_some(field.as_ref());
            (column.as_ref(), geometry)
        })
        .collect()
}

#[cfg(feature = "execute")]
fn row_values(
    columns: &[(
        &dyn flow_like_storage::datafusion::arrow::array::Array,
        Option<&flow_like_storage::arrow_schema::Field>,
    )],
    row_idx: usize,
) -> flow_like_types::Result<Vec<Value>> {
    columns
        .iter()
        .map(|(column, geometry)| match geometry {
            Some(field) => flow_like_storage::geometry::decode_value(*column, field, row_idx),
            None => array_value_to_plain_json(*column, row_idx),
        })
        .collect()
}

#[cfg(feature = "execute")]
fn row_object(headers: &[String], row: impl IntoIterator<Item = Value>) -> Value {
    Value::Object(headers.iter().cloned().zip(row).collect())
}

/// The rows as one JSON array of objects keyed in column order: the `rows` output of
/// [`batches_to_table_and_row_values`] without the table.
#[cfg(feature = "execute")]
pub fn batches_to_row_values(
    batches: &[flow_like_storage::datafusion::arrow::record_batch::RecordBatch],
) -> flow_like_types::Result<Value> {
    let (headers, rows) = batches_to_value_rows(batches)?;
    ensure_unique_columns(&headers)?;
    Ok(Value::Array(
        rows.into_iter()
            .map(|row| row_object(&headers, row))
            .collect(),
    ))
}

#[cfg(feature = "execute")]
fn value_rows_to_query_rows(headers: &[String], rows: &[Vec<Value>]) -> Vec<QueryRow> {
    rows.iter()
        .map(|row| {
            headers
                .iter()
                .cloned()
                .zip(row.iter().cloned())
                .collect::<QueryRow>()
        })
        .collect()
}

#[cfg(feature = "execute")]
pub fn batches_to_rows(
    batches: &[flow_like_storage::datafusion::arrow::record_batch::RecordBatch],
) -> flow_like_types::Result<Vec<QueryRow>> {
    let (headers, rows) = batches_to_value_rows(batches)?;
    ensure_unique_columns(&headers)?;
    Ok(value_rows_to_query_rows(&headers, &rows))
}

#[cfg(feature = "execute")]
pub fn batches_to_csv_table(
    batches: &[flow_like_storage::datafusion::arrow::record_batch::RecordBatch],
) -> flow_like_types::Result<CSVTable> {
    let (headers, rows) = batches_to_value_rows(batches)?;
    Ok(CSVTable::new(headers, rows, None))
}

/// The table and the rows as one JSON array of objects keyed in column order, from one pass.
/// As JSON it equals serializing `batches_to_table_and_rows`'s rows, without building and
/// re-serializing a hash map per row.
#[cfg(feature = "execute")]
pub fn batches_to_table_and_row_values(
    batches: &[flow_like_storage::datafusion::arrow::record_batch::RecordBatch],
) -> flow_like_types::Result<(CSVTable, Value)> {
    let (headers, rows) = batches_to_value_rows(batches)?;
    ensure_unique_columns(&headers)?;
    let row_values = Value::Array(
        rows.iter()
            .map(|row| row_object(&headers, row.iter().cloned()))
            .collect(),
    );
    Ok((CSVTable::new(headers, rows, None), row_values))
}

/// Both result shapes from one pass over the batches. The row objects keep the raw JSON values,
/// so they match `batches_to_rows` exactly; deriving them from the table would normalize
/// date-like strings, stringify unsigned values beyond i64 and flatten nested values.
#[cfg(feature = "execute")]
pub fn batches_to_table_and_rows(
    batches: &[flow_like_storage::datafusion::arrow::record_batch::RecordBatch],
) -> flow_like_types::Result<(CSVTable, Vec<QueryRow>)> {
    let (headers, rows) = batches_to_value_rows(batches)?;
    ensure_unique_columns(&headers)?;
    let query_rows = value_rows_to_query_rows(&headers, &rows);
    Ok((CSVTable::new(headers, rows, None), query_rows))
}

/// Which output of `df_sql_query` a [`QueryResultCell`] stands for.
#[cfg(feature = "execute")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryShape {
    /// The `CSVTable` of `table`.
    Table,
    /// The row objects of `rows`.
    Rows,
}

/// A `df_sql_query` result kept as its Arrow batches. Its JSON view is exactly what the node
/// writes when it renders at once: [`batches_to_csv_table`] for [`QueryShape::Table`],
/// [`batches_to_row_values`] for [`QueryShape::Rows`]. A JSON reader renders it once; a row
/// reader renders only the rows it reaches.
#[cfg(feature = "execute")]
pub struct QueryResultCell {
    batches: std::sync::Arc<[flow_like_storage::datafusion::arrow::record_batch::RecordBatch]>,
    headers: std::sync::Arc<[String]>,
    rows: usize,
    shape: QueryShape,
}

#[cfg(feature = "execute")]
impl QueryResultCell {
    /// The table and the rows as cells that render when read, or `None` where a result has to
    /// render now: rendering decodes geometry, which can fail on the data, so a schema holding
    /// geometry anywhere renders at once and fails in the node as it does today. Mixed batch
    /// schemas and repeated column names fail here with the errors rendering reports.
    pub fn pair(
        batches: &[flow_like_storage::datafusion::arrow::record_batch::RecordBatch],
    ) -> flow_like_types::Result<Option<(Self, Self)>> {
        let Some(first) = batches.first() else {
            return Ok(None);
        };
        ensure_consistent_batches(batches)?;
        let schema = first.schema();
        if schema
            .fields()
            .iter()
            .any(|field| flow_like_storage::geometry::contains_geometry_field(field))
        {
            return Ok(None);
        }
        let headers: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
        ensure_unique_columns(&headers)?;
        let batches: std::sync::Arc<[_]> = batches.into();
        let headers: std::sync::Arc<[String]> = headers.into();
        let rows = batches.iter().map(|batch| batch.num_rows()).sum();
        let cell = |shape| Self {
            batches: batches.clone(),
            headers: headers.clone(),
            rows,
            shape,
        };
        Ok(Some((cell(QueryShape::Table), cell(QueryShape::Rows))))
    }

    pub fn row_count(&self) -> usize {
        self.rows
    }

    pub fn shape(&self) -> QueryShape {
        self.shape
    }

    pub fn batches(&self) -> &[flow_like_storage::datafusion::arrow::record_batch::RecordBatch] {
        &self.batches
    }

    fn render(&self) -> flow_like_types::Result<Value> {
        match self.shape {
            QueryShape::Table => Ok(flow_like_types::json::to_value(batches_to_csv_table(
                &self.batches,
            )?)?),
            QueryShape::Rows => batches_to_row_values(&self.batches),
        }
    }
}

/// Rendering a checked result fails only where Arrow's buffers disagree with its data type.
#[cfg(feature = "execute")]
fn unrenderable(error: flow_like_types::Error) -> Value {
    tracing::error!("Rendering a checked SQL result failed: {error:#}");
    Value::Null
}

#[cfg(feature = "execute")]
impl flow_like::flow::cell::TableCell for QueryResultCell {
    fn to_json(&self) -> Value {
        self.render().unwrap_or_else(unrenderable)
    }

    fn rows(&self) -> Option<usize> {
        (self.shape == QueryShape::Rows).then_some(self.rows)
    }

    fn row(&self, index: usize) -> Option<Value> {
        self.render_rows(index, 1).pop()
    }

    fn rows_from(&self, index: usize) -> Vec<Value> {
        self.render_rows(index, CHUNK_ROWS)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The most rows a walk over a result renders at once.
#[cfg(feature = "execute")]
const CHUNK_ROWS: usize = 256;

#[cfg(feature = "execute")]
impl QueryResultCell {
    /// Up to `limit` rows from `index`, all from the batch that holds row `index`.
    fn render_rows(&self, index: usize, limit: usize) -> Vec<Value> {
        if self.shape != QueryShape::Rows {
            return Vec::new();
        }
        let mut offset = index;
        for batch in self.batches.iter() {
            if offset < batch.num_rows() {
                let columns = batch_columns(batch);
                let end = batch.num_rows().min(offset + limit);
                return (offset..end)
                    .map(|row| {
                        row_values(&columns, row)
                            .map(|values| row_object(&self.headers, values))
                            .unwrap_or_else(unrenderable)
                    })
                    .collect();
            }
            offset -= batch.num_rows();
        }
        Vec::new()
    }
}

/// A `df_sql_query_cached` result, the same whether it ran or came from the cache. Its JSON
/// view is the `CSVTable` for [`QueryShape::Table`], and for [`QueryShape::Rows`] one object
/// per row with the columns in table order.
#[cfg(feature = "execute")]
pub struct CachedResultCell {
    table: std::sync::Arc<CSVTable>,
    headers: std::sync::Arc<[String]>,
    shape: QueryShape,
}

#[cfg(feature = "execute")]
impl CachedResultCell {
    /// The table and its rows as cells that render when read. Repeated column names fail
    /// here, as rendering the rows would merge them.
    pub fn pair(table: CSVTable) -> flow_like_types::Result<(Self, Self)> {
        let headers = table.headers();
        ensure_unique_columns(&headers)?;
        let table = std::sync::Arc::new(table);
        let headers: std::sync::Arc<[String]> = headers.into();
        let cell = |shape| Self {
            table: table.clone(),
            headers: headers.clone(),
            shape,
        };
        Ok((cell(QueryShape::Table), cell(QueryShape::Rows)))
    }

    pub fn row_count(&self) -> usize {
        self.table.row_count()
    }

    fn render_row(&self, index: usize) -> Option<Value> {
        self.table
            .row_as_values(index)
            .map(|values| row_object(&self.headers, values))
    }
}

#[cfg(feature = "execute")]
impl flow_like::flow::cell::TableCell for CachedResultCell {
    fn to_json(&self) -> Value {
        match self.shape {
            QueryShape::Table => flow_like_types::json::to_value(&*self.table)
                .unwrap_or_else(|error| unrenderable(error.into())),
            QueryShape::Rows => Value::Array(
                (0..self.table.row_count())
                    .filter_map(|index| self.render_row(index))
                    .collect(),
            ),
        }
    }

    fn rows(&self) -> Option<usize> {
        (self.shape == QueryShape::Rows).then(|| self.table.row_count())
    }

    fn row(&self, index: usize) -> Option<Value> {
        if self.shape != QueryShape::Rows {
            return None;
        }
        self.render_row(index)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(feature = "execute")]
impl std::fmt::Debug for CachedResultCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedResultCell")
            .field("shape", &self.shape)
            .field("rows", &self.table.row_count())
            .field("columns", &self.headers)
            .finish()
    }
}

#[cfg(feature = "execute")]
impl std::fmt::Debug for QueryResultCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueryResultCell")
            .field("shape", &self.shape)
            .field("rows", &self.rows)
            .field("columns", &self.headers)
            .finish()
    }
}

#[cfg(all(test, feature = "execute"))]
fn array_value_to_json(
    array: &dyn flow_like_storage::datafusion::arrow::array::Array,
    idx: usize,
) -> flow_like_types::Result<flow_like_types::Value> {
    array_value_to_json_with_field(array, None, idx)
}

#[cfg(feature = "execute")]
fn array_value_to_json_with_field(
    array: &dyn flow_like_storage::datafusion::arrow::array::Array,
    field: Option<&flow_like_storage::arrow_schema::Field>,
    idx: usize,
) -> flow_like_types::Result<Value> {
    if let Some(field) = field.filter(|field| flow_like_storage::geometry::is_geometry_field(field))
    {
        return flow_like_storage::geometry::decode_value(array, field, idx);
    }
    array_value_to_plain_json(array, idx)
}

/// One cell of a column already known not to hold geometry.
#[cfg(feature = "execute")]
fn array_value_to_plain_json(
    array: &dyn flow_like_storage::datafusion::arrow::array::Array,
    idx: usize,
) -> flow_like_types::Result<Value> {
    use flow_like_storage::datafusion::arrow::array::*;
    use flow_like_storage::datafusion::arrow::datatypes::{DataType, TimeUnit};
    use flow_like_types::Value as JsonValue;

    if array.is_null(idx) {
        return Ok(JsonValue::Null);
    }

    let dt = array.data_type();
    let value = match dt {
        DataType::Binary => {
            let arr = typed_column::<BinaryArray>(array)?;
            JsonValue::Array(
                arr.value(idx)
                    .iter()
                    .copied()
                    .map(JsonValue::from)
                    .collect(),
            )
        }
        DataType::LargeBinary => {
            let arr = typed_column::<LargeBinaryArray>(array)?;
            JsonValue::Array(
                arr.value(idx)
                    .iter()
                    .copied()
                    .map(JsonValue::from)
                    .collect(),
            )
        }
        DataType::BinaryView => {
            let arr = typed_column::<BinaryViewArray>(array)?;
            JsonValue::Array(
                arr.value(idx)
                    .iter()
                    .copied()
                    .map(JsonValue::from)
                    .collect(),
            )
        }
        DataType::FixedSizeBinary(_) => {
            let arr = typed_column::<FixedSizeBinaryArray>(array)?;
            JsonValue::Array(
                arr.value(idx)
                    .iter()
                    .copied()
                    .map(JsonValue::from)
                    .collect(),
            )
        }
        DataType::Boolean => {
            let arr = typed_column::<BooleanArray>(array)?;
            JsonValue::Bool(arr.value(idx))
        }
        DataType::Int8 => {
            let arr = typed_column::<Int8Array>(array)?;
            JsonValue::Number(arr.value(idx).into())
        }
        DataType::Int16 => {
            let arr = typed_column::<Int16Array>(array)?;
            JsonValue::Number(arr.value(idx).into())
        }
        DataType::Int32 => {
            let arr = typed_column::<Int32Array>(array)?;
            JsonValue::Number(arr.value(idx).into())
        }
        DataType::Int64 => {
            let arr = typed_column::<Int64Array>(array)?;
            JsonValue::Number(arr.value(idx).into())
        }
        DataType::UInt8 => {
            let arr = typed_column::<UInt8Array>(array)?;
            JsonValue::Number(arr.value(idx).into())
        }
        DataType::UInt16 => {
            let arr = typed_column::<UInt16Array>(array)?;
            JsonValue::Number(arr.value(idx).into())
        }
        DataType::UInt32 => {
            let arr = typed_column::<UInt32Array>(array)?;
            JsonValue::Number(arr.value(idx).into())
        }
        DataType::UInt64 => {
            let arr = typed_column::<UInt64Array>(array)?;
            JsonValue::Number(arr.value(idx).into())
        }
        DataType::Float32 => {
            let arr = typed_column::<Float32Array>(array)?;
            let v = arr.value(idx) as f64;
            flow_like_types::json::Number::from_f64(v)
                .map(JsonValue::Number)
                .unwrap_or(JsonValue::Null)
        }
        DataType::Float64 => {
            let arr = typed_column::<Float64Array>(array)?;
            let v = arr.value(idx);
            flow_like_types::json::Number::from_f64(v)
                .map(JsonValue::Number)
                .unwrap_or(JsonValue::Null)
        }
        DataType::Utf8 => {
            let arr = typed_column::<StringArray>(array)?;
            JsonValue::String(arr.value(idx).to_string())
        }
        DataType::LargeUtf8 => {
            let arr = typed_column::<LargeStringArray>(array)?;
            JsonValue::String(arr.value(idx).to_string())
        }
        DataType::Utf8View => {
            let arr = typed_column::<StringViewArray>(array)?;
            JsonValue::String(arr.value(idx).to_string())
        }
        DataType::Decimal128(_, _) => {
            let arr = typed_column::<Decimal128Array>(array)?;
            decimal_string_to_json(arr.value_as_string(idx))
        }
        DataType::Decimal256(_, _) => {
            let arr = typed_column::<Decimal256Array>(array)?;
            decimal_string_to_json(arr.value_as_string(idx))
        }
        DataType::Date32 => {
            let arr = typed_column::<Date32Array>(array)?;
            let days = arr.value(idx);
            let epoch = chrono::DateTime::UNIX_EPOCH.date_naive();
            match chrono::TimeDelta::try_days(days as i64)
                .and_then(|offset| epoch.checked_add_signed(offset))
            {
                Some(date) => JsonValue::String(date.format("%Y-%m-%d").to_string()),
                None => JsonValue::Null,
            }
        }
        DataType::Date64 => {
            let arr = typed_column::<Date64Array>(array)?;
            let ms = arr.value(idx);
            let secs = ms.div_euclid(1000);
            let nsecs = (ms.rem_euclid(1000) * 1_000_000) as u32;
            if let Some(dt) = chrono::DateTime::from_timestamp(secs, nsecs) {
                JsonValue::String(dt.format("%Y-%m-%dT%H:%M:%S").to_string())
            } else {
                JsonValue::Null
            }
        }
        DataType::Timestamp(unit, timezone) => match unit {
            TimeUnit::Second => {
                let arr = typed_column::<TimestampSecondArray>(array)?;
                timestamp_to_json(arr.value(idx), *unit, timezone.as_deref())
            }
            TimeUnit::Millisecond => {
                let arr = typed_column::<TimestampMillisecondArray>(array)?;
                timestamp_to_json(arr.value(idx), *unit, timezone.as_deref())
            }
            TimeUnit::Microsecond => {
                let arr = typed_column::<TimestampMicrosecondArray>(array)?;
                timestamp_to_json(arr.value(idx), *unit, timezone.as_deref())
            }
            TimeUnit::Nanosecond => {
                let arr = typed_column::<TimestampNanosecondArray>(array)?;
                timestamp_to_json(arr.value(idx), *unit, timezone.as_deref())
            }
        },
        DataType::List(child) => {
            let arr = typed_column::<ListArray>(array)?;
            list_values_to_json_with_field(arr.value(idx).as_ref(), Some(child))?
        }
        DataType::LargeList(child) => {
            let arr = typed_column::<LargeListArray>(array)?;
            list_values_to_json_with_field(arr.value(idx).as_ref(), Some(child))?
        }
        DataType::FixedSizeList(child, _) => {
            let arr = typed_column::<FixedSizeListArray>(array)?;
            list_values_to_json_with_field(arr.value(idx).as_ref(), Some(child))?
        }
        DataType::Struct(fields) => {
            let arr = typed_column::<StructArray>(array)?;
            let mut object = flow_like_types::json::Map::with_capacity(fields.len());
            for (field, column) in fields.iter().zip(arr.columns().iter()) {
                object.insert(
                    field.name().clone(),
                    array_value_to_json_with_field(column.as_ref(), Some(field), idx)?,
                );
            }
            JsonValue::Object(object)
        }
        _ => {
            use flow_like_storage::arrow::util::display::{ArrayFormatter, FormatOptions};
            let options = FormatOptions::default();
            // Text stays text: only a numeric type, plain or dictionary-encoded, becomes a number.
            let numeric = match array.data_type() {
                DataType::Dictionary(_, values) => values.is_numeric(),
                other => other.is_numeric(),
            };
            match ArrayFormatter::try_new(array, &options) {
                Ok(formatter) if numeric => {
                    decimal_string_to_json(formatter.value(idx).to_string())
                }
                Ok(formatter) => JsonValue::String(formatter.value(idx).to_string()),
                Err(_) => JsonValue::Null,
            }
        }
    };

    Ok(value)
}

/// Read an Arrow column as its concrete array type. The `DataType` match above already selected
/// the layout, so a mismatch means the schema and the buffers disagree — surface that instead of
/// panicking inside a running flow.
#[cfg(feature = "execute")]
fn typed_column<T: flow_like_storage::datafusion::arrow::array::Array + 'static>(
    array: &dyn flow_like_storage::datafusion::arrow::array::Array,
) -> flow_like_types::Result<&T> {
    array.as_any().downcast_ref::<T>().ok_or_else(|| {
        flow_like_types::anyhow!(
            "reading SQL result column as {} failed: Arrow reported data type {}",
            std::any::type_name::<T>(),
            array.data_type()
        )
    })
}

/// Materialize the child values of one Arrow list cell as a JSON array. The slice handed in is
/// already narrowed to a single row's values, so every index belongs to that row.
#[cfg(feature = "execute")]
fn list_values_to_json_with_field(
    values: &dyn flow_like_storage::datafusion::arrow::array::Array,
    field: Option<&flow_like_storage::arrow_schema::Field>,
) -> flow_like_types::Result<Value> {
    let mut items = Vec::with_capacity(values.len());
    for idx in 0..values.len() {
        items.push(array_value_to_json_with_field(values, field, idx)?);
    }
    Ok(Value::Array(items))
}

/// A number when JSON can hold the value exactly, otherwise its decimal text.
#[cfg(feature = "execute")]
fn decimal_string_to_json(raw: String) -> Value {
    if let Ok(value) = raw.parse::<i64>() {
        return json!(value);
    }

    if let Ok(value) = raw.parse::<u64>() {
        return json!(value);
    }

    let significant_digits = raw.bytes().filter(|byte| byte.is_ascii_digit()).count();
    if significant_digits <= 15
        && let Ok(value) = raw.parse::<f64>()
        && let Some(number) = flow_like_types::json::Number::from_f64(value)
    {
        return Value::Number(number);
    }

    Value::String(raw)
}

#[cfg(feature = "execute")]
fn timestamp_to_json(
    value: i64,
    unit: flow_like_storage::datafusion::arrow::datatypes::TimeUnit,
    timezone: Option<&str>,
) -> Value {
    use flow_like_storage::datafusion::arrow::datatypes::TimeUnit;

    let (seconds, nanoseconds, naive_format, seconds_format) = match unit {
        TimeUnit::Second => (value, 0, "%Y-%m-%dT%H:%M:%S", chrono::SecondsFormat::Secs),
        TimeUnit::Millisecond => (
            value.div_euclid(1_000),
            (value.rem_euclid(1_000) * 1_000_000) as u32,
            "%Y-%m-%dT%H:%M:%S%.3f",
            chrono::SecondsFormat::Millis,
        ),
        TimeUnit::Microsecond => (
            value.div_euclid(1_000_000),
            (value.rem_euclid(1_000_000) * 1_000) as u32,
            "%Y-%m-%dT%H:%M:%S%.6f",
            chrono::SecondsFormat::Micros,
        ),
        TimeUnit::Nanosecond => (
            value.div_euclid(1_000_000_000),
            value.rem_euclid(1_000_000_000) as u32,
            "%Y-%m-%dT%H:%M:%S%.9f",
            chrono::SecondsFormat::Nanos,
        ),
    };

    chrono::DateTime::from_timestamp(seconds, nanoseconds)
        .map(|dt| {
            // Arrow timestamps with timezone metadata are physical instants. Normalize their JSON
            // representation to UTC RFC3339 so it can flow directly into a FlowLike Date pin.
            // Preserve the historical suffix-less representation for timezone-less wall clocks.
            let rendered = if timezone.is_some() {
                dt.to_rfc3339_opts(seconds_format, true)
            } else {
                dt.format(naive_format).to_string()
            };
            Value::String(rendered)
        })
        .unwrap_or(Value::Null)
}

#[cfg(all(test, feature = "execute"))]
#[allow(clippy::approx_constant)]
mod tests {
    use super::*;
    use flow_like_storage::datafusion::arrow::array::*;
    use flow_like_storage::datafusion::arrow::buffer::{NullBuffer, OffsetBuffer};
    use flow_like_storage::datafusion::arrow::datatypes::{
        DataType, Field, Int32Type, Int64Type, Schema,
    };
    use flow_like_storage::datafusion::arrow::record_batch::RecordBatch;
    use flow_like_types::tokio;
    use std::sync::Arc;

    #[tokio::test]
    async fn geometry_and_bytes_survive_row_and_csv_conversion() -> flow_like_types::Result<()> {
        let ctx = flow_like_storage::datafusion::prelude::SessionContext::new();
        flow_like_storage::databases::register_sql_functions(&ctx);
        let batches = ctx.sql("SELECT ST_Centroid(flow_geomfromtext('LINESTRING(10 20,20 30)')) AS center, arrow_cast('abc', 'Binary') AS bytes")
            .await?.collect().await?;
        let rows = batches_to_rows(&batches)?;
        assert_eq!(batches_to_table_and_row_values(&batches)?.1, json!(rows));
        assert_eq!(
            rows[0]["center"],
            json!({"type":"Point", "coordinates":[15.,25.]})
        );
        assert_eq!(rows[0]["bytes"], json!([97, 98, 99]));
        let nested = ctx
            .sql("SELECT ARRAY_AGG(NAMED_STRUCT('id', 1, 'geometry', flow_geomfromtext('POINT(13 52)'))) AS features")
            .await?
            .collect()
            .await?;
        assert_eq!(
            batches_to_rows(&nested)?[0]["features"],
            json!([{"id": 1, "geometry": {"type": "Point", "coordinates": [13., 52.]}}])
        );
        let csv = batches_to_csv_table(&batches)?;
        assert_eq!(
            csv.rows_as_values()[0]
                .iter()
                .map(
                    |value| flow_like_types::json::from_str::<Value>(value.as_str().unwrap())
                        .unwrap()
                )
                .collect::<Vec<_>>(),
            vec![rows[0]["center"].clone(), rows[0]["bytes"].clone()]
        );
        Ok(())
    }

    #[test]
    fn mismatched_batches_are_rejected_before_rows_are_mislabeled() {
        let first = create_simple_batch();
        let second = RecordBatch::try_new(
            Arc::new(Schema::new(vec![Field::new(
                "other",
                DataType::Int64,
                false,
            )])),
            vec![Arc::new(Int64Array::from(vec![1]))],
        )
        .unwrap();
        let batches = [first, second];
        assert!(batches_to_rows(&batches).is_err());
        assert!(batches_to_csv_table(&batches).is_err());
    }

    fn create_simple_batch() -> RecordBatch {
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("name", DataType::Utf8, false),
            Field::new("value", DataType::Float64, true),
        ]));

        let id_array = Int64Array::from(vec![1, 2, 3]);
        let name_array = StringArray::from(vec!["alice", "bob", "carol"]);
        let value_array = Float64Array::from(vec![Some(10.5), Some(20.0), None]);

        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(id_array),
                Arc::new(name_array),
                Arc::new(value_array),
            ],
        )
        .unwrap()
    }

    #[tokio::test]
    async fn date32_values_out_of_range_read_back_as_null() {
        let schema = Arc::new(Schema::new(vec![Field::new("day", DataType::Date32, true)]));
        let batch = RecordBatch::try_new(
            schema,
            vec![Arc::new(Date32Array::from(vec![20_675, i32::MAX]))],
        )
        .unwrap();

        let rows = batches_to_rows(&[batch]).unwrap();
        assert_eq!(rows[0].get("day"), Some(&json!("2026-08-10")));
        assert_eq!(rows[1].get("day"), Some(&Value::Null));
    }

    /// `SELECT t.id, u.id FROM t JOIN u` reaches us as two Arrow fields both named `id`. A row is
    /// keyed by name, so the first column used to be overwritten and vanish with no error.
    #[tokio::test]
    async fn duplicate_column_names_are_refused_instead_of_dropped() {
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("name", DataType::Utf8, false),
            Field::new("id", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(StringArray::from(vec!["alice"])),
                Arc::new(Int64Array::from(vec![99])),
            ],
        )
        .unwrap();

        let error = batches_to_rows(&[batch]).unwrap_err().to_string();
        assert!(error.contains("'id'"), "{error}");
        assert!(error.contains("Alias them apart"), "{error}");
    }

    #[tokio::test]
    async fn columns_differing_only_by_case_are_distinct_keys() {
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("ID", DataType::Int64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Int64Array::from(vec![99])),
            ],
        )
        .unwrap();

        let rows = batches_to_rows(&[batch]).unwrap();
        assert_eq!(rows[0].get("id"), Some(&json!(1)));
        assert_eq!(rows[0].get("ID"), Some(&json!(99)));
    }

    #[tokio::test]
    async fn test_batches_to_rows_empty() {
        let result = batches_to_rows(&[]).unwrap();
        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn test_batches_to_rows_with_data() {
        let batch = create_simple_batch();
        let rows = batches_to_rows(&[batch]).unwrap();

        assert_eq!(rows.len(), 3);

        let first_row = &rows[0];
        assert_eq!(first_row.get("id"), Some(&json!(1)));
        assert_eq!(first_row.get("name"), Some(&json!("alice")));
        assert_eq!(first_row.get("value"), Some(&json!(10.5)));

        let third_row = &rows[2];
        assert_eq!(third_row.get("id"), Some(&json!(3)));
        assert_eq!(third_row.get("name"), Some(&json!("carol")));
        assert_eq!(third_row.get("value"), Some(&Value::Null));
    }

    #[tokio::test]
    async fn single_pass_conversion_matches_the_separate_conversions() {
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, true),
            Field::new("label", DataType::Utf8, true),
            Field::new("big", DataType::UInt64, true),
            Field::new("score", DataType::Float64, true),
            Field::new("tags", DataType::Utf8, true),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![Some(1), None, Some(3)])),
                Arc::new(StringArray::from(vec![
                    Some("2021-01-01"),
                    Some("plain"),
                    None,
                ])),
                Arc::new(UInt64Array::from(vec![Some(u64::MAX), Some(5), None])),
                Arc::new(Float64Array::from(vec![Some(1.5), None, Some(-2.0)])),
                Arc::new(StringArray::from(vec![None, Some("[1,2]"), Some("x")])),
            ],
        )
        .unwrap();
        let batches = [batch.clone(), batch];

        let (table, rows) = batches_to_table_and_rows(&batches).unwrap();

        assert_eq!(rows, batches_to_rows(&batches).unwrap());
        assert_eq!(json!(table), json!(batches_to_csv_table(&batches).unwrap()));
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].get("big"), Some(&json!(u64::MAX)));
        assert_eq!(table.row_count(), 6);

        let (value_table, row_values) = batches_to_table_and_row_values(&batches).unwrap();
        assert_eq!(row_values, json!(rows));
        assert_eq!(json!(value_table), json!(table));
        let first_keys: Vec<&str> = row_values[0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(first_keys, ["id", "label", "big", "score", "tags"]);

        let (empty_table, empty_rows) = batches_to_table_and_rows(&[]).unwrap();
        assert_eq!(empty_table.row_count(), 0);
        assert!(empty_rows.is_empty());
        let (_, empty_values) = batches_to_table_and_row_values(&[]).unwrap();
        assert_eq!(empty_values, json!([]));
    }

    #[tokio::test]
    async fn test_batches_to_csv_table_empty() {
        let result = batches_to_csv_table(&[]).unwrap();
        assert_eq!(result.row_count(), 0);
    }

    #[tokio::test]
    async fn test_batches_to_csv_table_with_data() {
        let batch = create_simple_batch();
        let table = batches_to_csv_table(&[batch]).unwrap();

        assert_eq!(table.row_count(), 3);
        assert_eq!(table.headers(), vec!["id", "name", "value"]);
    }

    #[tokio::test]
    async fn test_batches_to_rows_multiple_batches() {
        let batch1 = create_simple_batch();
        let batch2 = create_simple_batch();
        let rows = batches_to_rows(&[batch1, batch2]).unwrap();

        assert_eq!(rows.len(), 6);
    }

    #[tokio::test]
    async fn test_array_value_to_json_null() {
        let array = Int64Array::from(vec![Some(1), None, Some(3)]);
        let value = array_value_to_json(&array, 1).unwrap();
        assert_eq!(value, Value::Null);
    }

    #[tokio::test]
    async fn test_array_value_to_json_boolean() {
        let array = BooleanArray::from(vec![true, false, true]);
        assert_eq!(array_value_to_json(&array, 0).unwrap(), json!(true));
        assert_eq!(array_value_to_json(&array, 1).unwrap(), json!(false));
    }

    #[tokio::test]
    async fn test_array_value_to_json_integers() {
        let i8_arr = Int8Array::from(vec![127i8]);
        let i16_arr = Int16Array::from(vec![32767i16]);
        let i32_arr = Int32Array::from(vec![2147483647i32]);
        let i64_arr = Int64Array::from(vec![9223372036854775807i64]);

        assert_eq!(array_value_to_json(&i8_arr, 0).unwrap(), json!(127));
        assert_eq!(array_value_to_json(&i16_arr, 0).unwrap(), json!(32767));
        assert_eq!(array_value_to_json(&i32_arr, 0).unwrap(), json!(2147483647));
        assert_eq!(
            array_value_to_json(&i64_arr, 0).unwrap(),
            json!(9223372036854775807i64)
        );
    }

    #[tokio::test]
    async fn test_array_value_to_json_unsigned_integers() {
        let u8_arr = UInt8Array::from(vec![255u8]);
        let u16_arr = UInt16Array::from(vec![65535u16]);
        let u32_arr = UInt32Array::from(vec![4294967295u32]);
        let u64_arr = UInt64Array::from(vec![18446744073709551615u64]);

        assert_eq!(array_value_to_json(&u8_arr, 0).unwrap(), json!(255));
        assert_eq!(array_value_to_json(&u16_arr, 0).unwrap(), json!(65535));
        assert_eq!(
            array_value_to_json(&u32_arr, 0).unwrap(),
            json!(4294967295u64)
        );
        assert_eq!(
            array_value_to_json(&u64_arr, 0).unwrap(),
            json!(18446744073709551615u64)
        );
    }

    #[tokio::test]
    async fn test_array_value_to_json_floats() {
        let f32_arr = Float32Array::from(vec![3.14f32]);
        let f64_arr = Float64Array::from(vec![2.718281828f64]);

        let f32_val = array_value_to_json(&f32_arr, 0).unwrap();
        let f64_val = array_value_to_json(&f64_arr, 0).unwrap();

        assert!(matches!(f32_val, Value::Number(_)));
        assert!(matches!(f64_val, Value::Number(_)));
    }

    #[tokio::test]
    async fn test_array_value_to_json_strings() {
        let utf8_arr = StringArray::from(vec!["hello world"]);
        let large_utf8_arr = LargeStringArray::from(vec!["large string test"]);

        assert_eq!(
            array_value_to_json(&utf8_arr, 0).unwrap(),
            json!("hello world")
        );
        assert_eq!(
            array_value_to_json(&large_utf8_arr, 0).unwrap(),
            json!("large string test")
        );
    }

    #[tokio::test]
    async fn test_array_value_to_json_date32() {
        let array = Date32Array::from(vec![18628]); // 2021-01-01
        let value = array_value_to_json(&array, 0).unwrap();
        assert_eq!(value, json!("2021-01-01"));
    }

    #[tokio::test]
    async fn timestamp_json_preserves_utc_awareness_without_changing_legacy_wall_clocks() {
        let value = 1_609_459_200_123_i64; // 2021-01-01T00:00:00.123Z
        let utc = TimestampMillisecondArray::from(vec![value]).with_timezone("UTC");
        let legacy = TimestampMillisecondArray::from(vec![value]);

        assert_eq!(
            array_value_to_json(&utc, 0).unwrap(),
            json!("2021-01-01T00:00:00.123Z")
        );
        assert_eq!(
            array_value_to_json(&legacy, 0).unwrap(),
            json!("2021-01-01T00:00:00.123")
        );
    }

    #[tokio::test]
    async fn test_array_value_to_json_decimal128() {
        let integer_array = Decimal128Array::from_iter_values([12])
            .with_precision_and_scale(20, 0)
            .unwrap();
        let scaled_array = Decimal128Array::from_iter_values([575000])
            .with_precision_and_scale(38, 4)
            .unwrap();

        assert_eq!(array_value_to_json(&integer_array, 0).unwrap(), json!(12));
        assert_eq!(array_value_to_json(&scaled_array, 0).unwrap(), json!(57.5));
    }

    #[tokio::test]
    async fn dictionary_strings_stay_strings_and_dictionary_numbers_stay_numbers() {
        let text: DictionaryArray<Int32Type> = vec!["007", "1.50", "abc"].into_iter().collect();
        assert_eq!(array_value_to_json(&text, 0).unwrap(), json!("007"));
        assert_eq!(array_value_to_json(&text, 1).unwrap(), json!("1.50"));
        assert_eq!(array_value_to_json(&text, 2).unwrap(), json!("abc"));

        let numbers = DictionaryArray::<Int32Type>::try_new(
            Int32Array::from(vec![1, 0]),
            Arc::new(Int64Array::from(vec![7, 12_345])),
        )
        .unwrap();
        assert_eq!(array_value_to_json(&numbers, 0).unwrap(), json!(12_345));
        assert_eq!(array_value_to_json(&numbers, 1).unwrap(), json!(7));
    }

    #[tokio::test]
    async fn date64_before_the_epoch_keeps_its_millisecond_remainder() {
        let array = Date64Array::from(vec![-1, -1_500, 1_500, 0]);
        assert_eq!(
            array_value_to_json(&array, 0).unwrap(),
            json!("1969-12-31T23:59:59")
        );
        assert_eq!(
            array_value_to_json(&array, 1).unwrap(),
            json!("1969-12-31T23:59:58")
        );
        assert_eq!(
            array_value_to_json(&array, 2).unwrap(),
            json!("1970-01-01T00:00:01")
        );
        assert_eq!(
            array_value_to_json(&array, 3).unwrap(),
            json!("1970-01-01T00:00:00")
        );
    }

    fn subscription_fields() -> (Arc<Field>, Arc<Field>) {
        (
            Arc::new(Field::new("sub", DataType::Utf8, true)),
            Arc::new(Field::new("threshold", DataType::Int64, true)),
        )
    }

    fn subscriptions_list_array() -> ListArray {
        let (sub_field, threshold_field) = subscription_fields();
        let entries = StructArray::from(vec![
            (
                sub_field.clone(),
                Arc::new(StringArray::from(vec!["user-a", "user-b"])) as ArrayRef,
            ),
            (
                threshold_field.clone(),
                Arc::new(Int64Array::from(vec![30i64, 50i64])) as ArrayRef,
            ),
        ]);
        let item_field = Arc::new(Field::new(
            "item",
            DataType::Struct(vec![sub_field, threshold_field].into()),
            true,
        ));

        ListArray::new(
            item_field,
            OffsetBuffer::new(vec![0i32, 2i32].into()),
            Arc::new(entries),
            None,
        )
    }

    #[tokio::test]
    async fn primitive_list_becomes_json_array() {
        let array = ListArray::from_iter_primitive::<Int32Type, _, _>(vec![Some(vec![
            Some(1),
            Some(2),
            None,
        ])]);

        assert_eq!(
            array_value_to_json(&array, 0).unwrap(),
            json!([1, 2, Value::Null])
        );
    }

    #[tokio::test]
    async fn empty_list_becomes_empty_json_array() {
        let array = ListArray::from_iter_primitive::<Int32Type, _, _>(vec![
            Some(vec![] as Vec<Option<i32>>),
            None,
        ]);

        assert_eq!(array_value_to_json(&array, 0).unwrap(), json!([]));
        assert_eq!(array_value_to_json(&array, 1).unwrap(), Value::Null);
    }

    #[tokio::test]
    async fn large_and_fixed_size_lists_become_json_arrays() {
        let large = LargeListArray::from_iter_primitive::<Int64Type, _, _>(vec![Some(vec![
            Some(7i64),
            Some(8i64),
        ])]);
        let fixed = FixedSizeListArray::from_iter_primitive::<Int32Type, _, _>(
            vec![Some(vec![Some(4), Some(5)])],
            2,
        );

        assert_eq!(array_value_to_json(&large, 0).unwrap(), json!([7, 8]));
        assert_eq!(array_value_to_json(&fixed, 0).unwrap(), json!([4, 5]));
    }

    #[tokio::test]
    async fn struct_becomes_json_object_and_keeps_null_fields() {
        let (sub_field, threshold_field) = subscription_fields();
        let array = StructArray::from(vec![
            (
                sub_field,
                Arc::new(StringArray::from(vec![Some("user-a"), None])) as ArrayRef,
            ),
            (
                threshold_field,
                Arc::new(Int64Array::from(vec![Some(30i64), None])) as ArrayRef,
            ),
        ]);

        assert_eq!(
            array_value_to_json(&array, 0).unwrap(),
            json!({"sub": "user-a", "threshold": 30})
        );
        assert_eq!(
            array_value_to_json(&array, 1).unwrap(),
            json!({"sub": Value::Null, "threshold": Value::Null})
        );
    }

    #[tokio::test]
    async fn null_struct_row_becomes_json_null() {
        let (sub_field, threshold_field) = subscription_fields();
        let array = StructArray::try_new(
            vec![sub_field, threshold_field].into(),
            vec![
                Arc::new(StringArray::from(vec!["user-a", "user-b"])) as ArrayRef,
                Arc::new(Int64Array::from(vec![30i64, 50i64])) as ArrayRef,
            ],
            Some(NullBuffer::from(vec![true, false])),
        )
        .unwrap();

        assert_eq!(
            array_value_to_json(&array, 0).unwrap(),
            json!({"sub": "user-a", "threshold": 30})
        );
        assert_eq!(array_value_to_json(&array, 1).unwrap(), Value::Null);
    }

    #[tokio::test]
    async fn list_of_structs_becomes_array_of_json_objects() {
        let array = subscriptions_list_array();

        assert_eq!(
            array_value_to_json(&array, 0).unwrap(),
            json!([
                {"sub": "user-a", "threshold": 30},
                {"sub": "user-b", "threshold": 50},
            ])
        );
    }

    #[tokio::test]
    async fn batches_to_rows_keeps_nested_lists_as_arrays() {
        let array = subscriptions_list_array();
        let schema = Arc::new(Schema::new(vec![Field::new(
            "subscriptions",
            array.data_type().clone(),
            true,
        )]));
        let batch = RecordBatch::try_new(schema, vec![Arc::new(array)]).unwrap();

        let rows = batches_to_rows(&[batch]).unwrap();
        let subscriptions = rows[0].get("subscriptions").unwrap();

        assert!(
            matches!(subscriptions, Value::Array(_)),
            "expected a JSON array, got {subscriptions:?}"
        );
        assert_eq!(
            subscriptions,
            &json!([
                {"sub": "user-a", "threshold": 30},
                {"sub": "user-b", "threshold": 50},
            ])
        );
    }

    #[tokio::test]
    async fn array_agg_named_struct_survives_as_nested_json() {
        use flow_like_storage::datafusion::prelude::SessionContext;

        let ctx = SessionContext::new();
        let df = ctx
            .sql(
                "SELECT ARRAY_AGG(
                    NAMED_STRUCT(
                        'sub', user_sub,
                        'threshold', relevance_threshold
                    )
                    ORDER BY user_sub
                ) AS subscriptions
                FROM (
                    VALUES
                        ('user-a', 30),
                        ('user-b', 50)
                ) AS subscriptions(user_sub, relevance_threshold)",
            )
            .await
            .unwrap();
        let batches = df.collect().await.unwrap();

        let rows = batches_to_rows(&batches).unwrap();
        assert_eq!(rows.len(), 1);

        let subscriptions = rows[0].get("subscriptions").unwrap();
        assert!(
            matches!(subscriptions, Value::Array(_)),
            "expected a JSON array, got {subscriptions:?}"
        );
        assert_eq!(
            subscriptions,
            &json!([
                {"sub": "user-a", "threshold": 30},
                {"sub": "user-b", "threshold": 50},
            ])
        );
    }

    #[tokio::test]
    async fn lazy_query_cells_render_what_the_node_renders_at_once() -> flow_like_types::Result<()>
    {
        use flow_like::flow::cell::{Cell as FlowCell, TableCell};
        use flow_like_storage::datafusion::prelude::{SessionConfig, SessionContext};
        let ctx = SessionContext::new_with_config(SessionConfig::new().with_batch_size(4));
        flow_like_storage::databases::register_sql_functions(&ctx);
        let batches = ctx
            .sql(
                "SELECT value AS id, value % 3 = 0 AS fizz, value * 1.5 AS scaled, \
                 CAST(value AS DECIMAL(10, 2)) AS price, \
                 CASE WHEN value % 2 = 0 THEN NULL ELSE concat('row-', CAST(value AS VARCHAR)) END AS label, \
                 make_array(value, value + 1) AS pair, named_struct('a', value, 'b', 'x') AS rec, \
                 arrow_cast('ab', 'Binary') AS bytes, to_timestamp_millis(value * 1000) AS at, \
                 CAST('2024-01-01' AS DATE) AS day FROM range(10)",
            )
            .await?
            .collect()
            .await?;
        assert!(batches.len() > 1, "{} batches", batches.len());
        let (table, rows) = QueryResultCell::pair(&batches)?.expect("no geometry renders lazily");
        let (eager_table, eager_rows) = batches_to_table_and_row_values(&batches)?;
        assert_eq!(rows.to_json(), eager_rows);
        assert_eq!(table.to_json(), json!(eager_table));
        assert_eq!(
            (rows.rows(), table.rows(), rows.row_count()),
            (Some(10), None, 10)
        );
        for index in 0..11 {
            assert_eq!(
                rows.row(index),
                eager_rows.get(index).cloned(),
                "row {index}"
            );
            assert_eq!(table.row(index), None);
            assert_eq!(
                rows.rows_from(index).first(),
                eager_rows.get(index),
                "chunk from {index}"
            );
        }
        let mut walk = flow_like::flow::cell::ArrayItems::rows(Arc::new(rows));
        let walked: Vec<Value> = (0..walk.len())
            .filter_map(|index| walk.take(index))
            .collect();
        assert_eq!(Value::Array(walked), eager_rows);
        assert!(table.rows_from(0).is_empty());
        let (_, rows) = QueryResultCell::pair(&batches)?.unwrap();
        assert_eq!(FlowCell::Table(Arc::new(rows)).to_json(), eager_rows);

        for geometry in [
            "SELECT flow_geomfromtext('POINT(13 52)') AS place",
            "SELECT ARRAY_AGG(NAMED_STRUCT('id', 1, 'geometry', flow_geomfromtext('POINT(13 52)'))) AS features",
        ] {
            let batches = ctx.sql(geometry).await?.collect().await?;
            assert!(QueryResultCell::pair(&batches)?.is_none(), "{geometry}");
        }
        let duplicate = ctx
            .sql("SELECT t.value, u.value FROM range(2) t JOIN range(2) u ON t.value = u.value")
            .await?
            .collect()
            .await?;
        assert_eq!(
            QueryResultCell::pair(&duplicate).unwrap_err().to_string(),
            batches_to_table_and_row_values(&duplicate)
                .unwrap_err()
                .to_string()
        );
        assert!(QueryResultCell::pair(&[])?.is_none());
        Ok(())
    }
}
