use crate::data::datafusion::query::{QueryResultCell, QueryShape};
use flow_like::flow::{
    cell::{Cell, TableCell},
    execution::context::ExecutionContext,
};
use flow_like_storage::{
    arrow_array::RecordBatch,
    arrow_utils::record_batch_to_value,
    databases::vector::lancedb::{QueryRows, record_batches_to_vec},
};
use flow_like_types::{Value, json::json};
use std::sync::Arc;

/// The most rows a walk over the rows renders at once.
const CHUNK_ROWS: usize = 256;

/// The rows of a Lance read, kept as its batches. Its JSON view is exactly the array the node
/// writes when it renders at once; a row reader renders only the rows it reaches.
struct LanceRows {
    batches: Arc<[RecordBatch]>,
    rows: usize,
}

/// The store hands over batches only where [`flow_like_storage::arrow_utils::renders_infallibly`]
/// holds, so rendering fails only where Arrow's buffers contradict their data type.
fn unrenderable(error: flow_like_types::Error) -> Value {
    tracing::error!("Rendering checked Lance rows failed: {error:#}");
    Value::Null
}

impl LanceRows {
    fn locate(&self, index: usize) -> Option<(&RecordBatch, usize)> {
        let mut offset = index;
        for batch in self.batches.iter() {
            if offset < batch.num_rows() {
                return Some((batch, offset));
            }
            offset -= batch.num_rows();
        }
        None
    }

    fn render(batch: &RecordBatch, offset: usize, len: usize) -> Vec<Value> {
        record_batch_to_value(&batch.slice(offset, len))
            .unwrap_or_else(|error| vec![unrenderable(error); len])
    }
}

impl TableCell for LanceRows {
    fn to_json(&self) -> Value {
        record_batches_to_vec(Some(self.batches.to_vec()))
            .map(Value::Array)
            .unwrap_or_else(unrenderable)
    }

    fn rows(&self) -> Option<usize> {
        Some(self.rows)
    }

    fn row(&self, index: usize) -> Option<Value> {
        let (batch, offset) = self.locate(index)?;
        Self::render(batch, offset, 1).pop()
    }

    fn rows_from(&self, index: usize) -> Vec<Value> {
        let Some((batch, offset)) = self.locate(index) else {
            return Vec::new();
        };
        Self::render(batch, offset, (batch.num_rows() - offset).min(CHUNK_ROWS))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl std::fmt::Debug for LanceRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LanceRows")
            .field("rows", &self.rows)
            .field("batches", &self.batches.len())
            .finish()
    }
}

/// The batches behind `table` where its JSON view is their row objects: a Lance read's rows or
/// a SQL query's `rows`.
pub(crate) fn row_batches(table: &dyn TableCell) -> Option<Vec<RecordBatch>> {
    let any = table.as_any();
    if let Some(rows) = any.downcast_ref::<LanceRows>() {
        return Some(rows.batches.to_vec());
    }
    any.downcast_ref::<QueryResultCell>()
        .filter(|cell| cell.shape() == QueryShape::Rows)
        .map(|cell| cell.batches().to_vec())
}

/// Writes a read's rows to `pin`: batches as a table that renders when read, rendered rows as
/// the JSON array they are.
pub(crate) async fn write_rows(
    context: &mut ExecutionContext,
    pin: &str,
    rows: QueryRows,
) -> flow_like_types::Result<()> {
    match rows {
        QueryRows::Batches(batches) => {
            let rows = batches.iter().map(RecordBatch::num_rows).sum();
            let table = LanceRows {
                batches: batches.into(),
                rows,
            };
            context
                .set_pin_cell(pin, Cell::Table(Arc::new(table)))
                .await
        }
        QueryRows::Values(values) => context.set_pin_value(pin, json!(values)).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_storage::{
        arrow_array::{ArrayRef, FixedSizeListArray, Int64Array, StringArray, types::Float32Type},
        arrow_schema::{DataType, Field, Schema},
        arrow_utils::renders_infallibly,
    };

    fn batch(ids: std::ops::Range<i64>) -> RecordBatch {
        let id: ArrayRef = Arc::new(Int64Array::from_iter_values(ids.clone()));
        let text: ArrayRef = Arc::new(StringArray::from_iter(
            ids.clone()
                .map(|id| (id % 3 != 0).then(|| format!("row {id}"))),
        ));
        let vector: ArrayRef = Arc::new(
            FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
                ids.map(|id| Some([Some(id as f32 / 4.0), Some(-1.5), None])),
                3,
            ),
        );
        let schema = Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("text", DataType::Utf8, true),
            Field::new(
                "vector",
                DataType::FixedSizeList(
                    Arc::new(Field::new_list_field(DataType::Float32, true)),
                    3,
                ),
                true,
            ),
        ]);
        RecordBatch::try_new(Arc::new(schema), vec![id, text, vector]).unwrap()
    }

    #[test]
    fn lance_rows_render_what_the_node_renders_at_once() {
        let batches = vec![batch(0..300), batch(300..301), batch(301..900)];
        assert!(renders_infallibly(&batches));
        let eager = record_batches_to_vec(Some(batches.clone())).unwrap();
        let table = LanceRows {
            rows: eager.len(),
            batches: batches.into(),
        };

        assert_eq!(table.to_json(), json!(eager));
        assert_eq!(table.rows(), Some(900));
        for index in [0, 1, 255, 256, 299, 300, 301, 899] {
            assert_eq!(table.row(index).as_ref(), eager.get(index), "row {index}");
        }
        assert_eq!(table.row(900), None);

        let mut walked = Vec::new();
        while walked.len() < eager.len() {
            let chunk = table.rows_from(walked.len());
            assert!(!chunk.is_empty() && chunk.len() <= CHUNK_ROWS);
            walked.extend(chunk);
        }
        assert_eq!(walked, eager);
        assert!(table.rows_from(900).is_empty());
    }

    #[test]
    fn only_row_objects_hand_over_their_batches() {
        let batches = vec![batch(0..4), batch(4..6)];
        let lance = LanceRows {
            rows: 6,
            batches: batches.clone().into(),
        };
        assert_eq!(row_batches(&lance), Some(batches.clone()));
        let (table, rows) = QueryResultCell::pair(&batches).unwrap().unwrap();
        assert_eq!(row_batches(&rows), Some(batches));
        assert!(
            row_batches(&table).is_none(),
            "a CSV table is not row objects"
        );
    }

    mod sql_rows {
        use super::*;
        use crate::data::datafusion::query::batches_to_row_values;
        use flow_like_storage::databases::vector::{
            VectorStore, batch_input::InsertBatches, lancedb::LanceDBVectorStore,
        };
        use flow_like_storage::datafusion::prelude::SessionContext;
        use flow_like_storage::lancedb::query::ExecutableQuery;
        use futures::TryStreamExt;

        async fn query(ids: std::ops::Range<i64>) -> Vec<RecordBatch> {
            let sql = format!(
                "SELECT value AS id, CAST(value AS INT) AS small, value * 0.5 AS score, \
                 concat('row-', CAST(value AS VARCHAR)) AS label, value % 2 = 0 AS even, \
                 CASE WHEN value % 3 = 0 THEN NULL ELSE 'x' END AS maybe, \
                 arrow_cast(CAST(value AS INT) + 19723, 'Date32') AS day, \
                 to_timestamp_millis(value * 1000) AS at, \
                 CAST(value AS DECIMAL(10, 2)) / 4 AS price, \
                 make_array(value, value + 1) AS pair, \
                 make_array(CAST(value AS DOUBLE) / 10, 1.0, 0.5) AS vector \
                 FROM range({}, {})",
                ids.start, ids.end
            );
            SessionContext::new()
                .sql(&sql)
                .await
                .unwrap()
                .collect()
                .await
                .unwrap()
        }

        fn rows(batches: &[RecordBatch]) -> Vec<Value> {
            match batches_to_row_values(batches).unwrap() {
                Value::Array(rows) => rows,
                other => panic!("rows rendered as {other}"),
            }
        }

        async fn stored(store: &LanceDBVectorStore) -> RecordBatch {
            let table = store.raw().await.unwrap();
            let batches: Vec<RecordBatch> = table
                .query()
                .execute()
                .await
                .unwrap()
                .try_collect()
                .await
                .unwrap();
            flow_like_storage::arrow::compute::concat_batches(
                &table.schema().await.unwrap(),
                &batches,
            )
            .unwrap()
        }

        /// A table an earlier Arrow insert made takes a query's batches as they are; one the
        /// JSON path made (dates as text) takes their JSON rows. Either way it stores what the
        /// query's JSON rows would store.
        #[tokio::test(flavor = "multi_thread")]
        async fn sql_rows_store_what_their_json_rows_store() {
            let dir = std::env::temp_dir().join(format!(
                "flow-like-sql-rows-{}",
                flow_like_types::create_id()
            ));
            for seeded_by_arrow in [true, false] {
                let path = dir.join(seeded_by_arrow.to_string());
                let mut arrow = LanceDBVectorStore::new(path.clone(), "arrow".into())
                    .await
                    .unwrap();
                let mut json = LanceDBVectorStore::new(path, "json".into()).await.unwrap();
                let seed = query(0..3).await;
                if seeded_by_arrow {
                    assert!(arrow.insert_batches(&seed).await.unwrap());
                    assert!(json.insert_batches(&seed).await.unwrap());
                } else {
                    arrow.insert(rows(&seed)).await.unwrap();
                    json.insert(rows(&seed)).await.unwrap();
                }

                let more = query(3..9).await;
                let took = arrow.insert_batches(&more).await.unwrap();
                if !took {
                    arrow.insert(rows(&more)).await.unwrap();
                }
                json.insert(rows(&more)).await.unwrap();

                assert_eq!(took, seeded_by_arrow);
                let (arrow, json) = (stored(&arrow).await, stored(&json).await);
                assert_eq!(arrow.num_rows(), 9);
                assert_eq!(
                    arrow,
                    json,
                    "seeded by arrow: {seeded_by_arrow}\narrow: {:#?}\njson: {:#?}",
                    record_batches_to_vec(Some(vec![arrow.clone()])),
                    record_batches_to_vec(Some(vec![json.clone()]))
                );
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
