use super::VectorStore;
use super::batch_input::InsertBatches;
use super::lancedb::is_batch_wide_failure;
use arrow_array::RecordBatch;
use arrow_schema::Schema;
use flow_like_types::{Cacheable, Result, Value, anyhow, async_trait};
use std::any::Any;
use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct BufferedWriteOrigin {
    pub node_id: Arc<str>,
    pub operation_id: Option<String>,
}

impl BufferedWriteOrigin {
    pub fn new(node_id: Arc<str>, operation_id: Option<String>) -> Self {
        Self {
            node_id,
            operation_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum BufferedWriteKind {
    Insert,
    Upsert,
}

impl fmt::Display for BufferedWriteKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Insert => f.write_str("insert"),
            Self::Upsert => f.write_str("upsert"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BufferedWriteFailure {
    pub origin: Option<BufferedWriteOrigin>,
    pub operation: BufferedWriteKind,
    pub error: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BufferedWriteError {
    pub failures: Vec<BufferedWriteFailure>,
}

impl BufferedWriteError {
    pub fn new(failures: Vec<BufferedWriteFailure>) -> Self {
        Self { failures }
    }

    pub fn skipped_records(&self) -> usize {
        self.failures.len()
    }
}

impl fmt::Display for BufferedWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Database flush completed with {} row write failure(s)",
            self.skipped_records()
        )
    }
}

impl std::error::Error for BufferedWriteError {}

#[derive(Clone)]
struct BufferedItem {
    value: Value,
    origin: Option<BufferedWriteOrigin>,
}

/// The JSON rows of an Arrow insert, rendered only when the batches cannot go as they are.
pub type RenderRows = Arc<dyn Fn() -> Result<Vec<Value>> + Send + Sync>;

struct BufferedBatches {
    batches: Vec<RecordBatch>,
    rows: RenderRows,
    origin: Option<BufferedWriteOrigin>,
}

impl BufferedBatches {
    fn len(&self) -> usize {
        self.batches.iter().map(RecordBatch::num_rows).sum()
    }
}

enum BufferedOp {
    Insert(Vec<BufferedItem>),
    Upsert(Vec<BufferedItem>, String),
    InsertBatches(BufferedBatches),
}

impl BufferedOp {
    fn origins(&self) -> Vec<Option<&BufferedWriteOrigin>> {
        match self {
            BufferedOp::Insert(items) | BufferedOp::Upsert(items, _) => {
                items.iter().map(|item| item.origin.as_ref()).collect()
            }
            BufferedOp::InsertBatches(batches) => vec![batches.origin.as_ref()],
        }
    }
}

pub struct BufferedVectorStore<T: VectorStore> {
    inner: T,
    buffer: Vec<BufferedOp>,
    buffered_count: usize,
    batch_size: usize,
    pending_failures: Vec<BufferedWriteFailure>,
}

impl<T: VectorStore + 'static> Cacheable for BufferedVectorStore<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl<T: VectorStore + InsertBatches> BufferedVectorStore<T> {
    /// Flushes once `batch_size` rows are queued; 0 writes every call through, like 1.
    pub fn new(inner: T, batch_size: usize) -> Self {
        Self {
            inner,
            buffer: Vec::new(),
            buffered_count: 0,
            batch_size: batch_size.max(1),
            pending_failures: Vec::new(),
        }
    }

    pub fn batch_size(&self) -> usize {
        self.batch_size
    }

    pub fn inner(&self) -> &T {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }

    /// The store to read from, refused while writes wait as the trait's reads refuse them.
    pub fn readable(&self) -> Result<&T> {
        if !self.buffer.is_empty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before reading"
            ));
        }
        Ok(&self.inner)
    }

    /// Drops every queued write without persisting it. Used when the target
    /// table is about to be deleted: flushing would recreate the table the
    /// caller is dropping, because `insert`/`upsert` bootstrap a missing table.
    pub fn discard_buffer(&mut self) {
        self.buffer.clear();
        self.buffered_count = 0;
    }

    pub fn take_write_failures(&mut self) -> Vec<BufferedWriteFailure> {
        std::mem::take(&mut self.pending_failures)
    }

    pub fn has_write_failures(&self) -> bool {
        !self.pending_failures.is_empty()
    }

    pub fn write_failure_report(&self) -> Option<BufferedWriteError> {
        (!self.pending_failures.is_empty())
            .then(|| BufferedWriteError::new(self.pending_failures.clone()))
    }

    pub fn pending_write_origins(&self) -> Vec<BufferedWriteOrigin> {
        self.buffer
            .iter()
            .flat_map(BufferedOp::origins)
            .flatten()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn has_unattributed_pending_writes(&self) -> bool {
        self.buffer
            .iter()
            .any(|operation| operation.origins().iter().any(Option::is_none))
    }

    async fn flush_buffer(&mut self) -> Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }

        let mut ops = std::mem::take(&mut self.buffer).into_iter().peekable();
        self.buffered_count = 0;

        // Coalesce consecutive ops of the same kind
        let mut failures = Vec::new();
        while let Some(op) = ops.next() {
            match op {
                BufferedOp::Insert(mut merged) => {
                    while let Some(BufferedOp::Insert(items)) =
                        ops.next_if(|next| matches!(next, BufferedOp::Insert(_)))
                    {
                        merged.extend(items);
                    }
                    failures.extend(Self::write_smart(&mut self.inner, merged, None).await);
                }
                BufferedOp::Upsert(mut merged, id_field) => {
                    while let Some(BufferedOp::Upsert(items, _)) = ops.next_if(
                        |next| matches!(next, BufferedOp::Upsert(_, next_id) if *next_id == id_field),
                    ) {
                        merged.extend(items);
                    }
                    failures
                        .extend(Self::write_smart(&mut self.inner, merged, Some(&id_field)).await);
                }
                BufferedOp::InsertBatches(batches) => {
                    failures.extend(Self::write_batches(&mut self.inner, batches).await);
                }
            }
        }

        if !failures.is_empty() {
            self.pending_failures.extend(failures.iter().cloned());
            return Err(anyhow!(BufferedWriteError::new(failures)));
        }

        Ok(())
    }

    /// Rows without a key never match an existing row, so each one is kept.
    /// Numbers compare by value, except for integer key columns: those reject
    /// `1.0`, and folding it into `1` would discard the row that can be written.
    fn upsert_key(value: &Value, numeric: bool) -> Option<String> {
        match value {
            Value::Null => None,
            Value::Number(number) if numeric => Some(match number.as_f64() {
                Some(float)
                    if number.is_f64() && float.fract() == 0.0 && float.abs() < i64::MAX as f64 =>
                {
                    (float as i64).to_string()
                }
                _ => number.to_string(),
            }),
            value => flow_like_types::json::to_string(value).ok(),
        }
    }

    fn dedupe_upsert_items(
        items: Vec<BufferedItem>,
        id_field: &str,
        numeric: bool,
    ) -> Vec<BufferedItem> {
        if items.len() <= 1 {
            return items;
        }

        let mut seen_ids = HashSet::new();
        let mut deduped = Vec::with_capacity(items.len());

        for item in items.into_iter().rev() {
            let key = item
                .value
                .get(id_field)
                .and_then(|id| Self::upsert_key(id, numeric));
            if key.is_none_or(|key| seen_ids.insert(key)) {
                deduped.push(item);
            }
        }

        deduped.reverse();
        deduped
    }

    /// Separates rows whose keys match the table's columns exactly from the rest.
    fn partition_by_schema(
        schema: &Schema,
        items: Vec<BufferedItem>,
    ) -> (Vec<BufferedItem>, Vec<BufferedItem>) {
        let columns: BTreeSet<&str> = schema
            .fields()
            .iter()
            .map(|field| field.name().as_str())
            .collect();
        items.into_iter().partition(|item| {
            item.value.as_object().is_some_and(|row| {
                row.len() == columns.len() && row.keys().all(|key| columns.contains(key.as_str()))
            })
        })
    }

    fn values(items: &[BufferedItem]) -> Vec<Value> {
        items.iter().map(|item| item.value.clone()).collect()
    }

    /// Writes schema-compatible rows as one batch and the rest separately.
    /// Returns every terminal record failure with its originating write.
    async fn write_smart(
        inner: &mut T,
        items: Vec<BufferedItem>,
        id_field: Option<&str>,
    ) -> Vec<BufferedWriteFailure> {
        if items.is_empty() {
            return Vec::new();
        }

        let schema = inner.schema().await.ok();
        let items = match id_field {
            Some(id_field) => {
                let integer_key = schema
                    .as_ref()
                    .and_then(|schema| schema.field_with_name(id_field).ok())
                    .is_some_and(|field| field.data_type().is_integer());
                Self::dedupe_upsert_items(items, id_field, !integer_key)
            }
            None => items,
        };

        // Without a table the first write creates it, so there is no schema to partition by.
        let Some(schema) = schema else {
            return Self::divide_and_conquer(inner, items, id_field).await;
        };

        let (compatible, outliers) = Self::partition_by_schema(&schema, items);
        let mut failures = Self::divide_and_conquer(inner, compatible, id_field).await;
        if !outliers.is_empty() {
            eprintln!(
                "[BufferedVectorStore] Schema mismatch: {} outlier records, writing them separately",
                outliers.len()
            );
            failures.extend(Self::divide_and_conquer(inner, outliers, id_field).await);
        }
        failures
    }

    /// Writes the batches as they are where the table takes them. Otherwise, and when that
    /// write fails for something in the rows, their JSON rows go as a JSON insert would, so
    /// rejected rows are isolated the same way. A failure every subset would repeat fails the
    /// rows once, as it fails a JSON insert.
    async fn write_batches(inner: &mut T, batches: BufferedBatches) -> Vec<BufferedWriteFailure> {
        match inner.insert_batches(&batches.batches).await {
            Ok(true) => return Vec::new(),
            Ok(false) => {}
            Err(error) if is_batch_wide_failure(&error) => {
                return Self::batch_failures(&batches, &error);
            }
            Err(error) => eprintln!(
                "[BufferedVectorStore] Arrow insert of {} record(s) failed, writing their rows: {error:#}",
                batches.len()
            ),
        }
        let items = match (batches.rows)() {
            Ok(rows) => rows
                .into_iter()
                .map(|value| BufferedItem {
                    value,
                    origin: batches.origin.clone(),
                })
                .collect(),
            Err(error) => return Self::batch_failures(&batches, &error),
        };
        Self::write_smart(inner, items, None).await
    }

    fn batch_failures(
        batches: &BufferedBatches,
        error: &flow_like_types::Error,
    ) -> Vec<BufferedWriteFailure> {
        let failure = BufferedWriteFailure {
            origin: batches.origin.clone(),
            operation: BufferedWriteKind::Insert,
            error: format!("{error:#}"),
        };
        vec![failure; batches.len().max(1)]
    }

    /// Splits a rejected batch until the rejected rows are isolated. A failure
    /// no subset can avoid (storage, credentials, a missing table, losing every
    /// commit race) fails the batch once instead: each split would repeat it,
    /// and for a keyed upsert each attempt is a full-table merge.
    fn divide_and_conquer<'a>(
        inner: &'a mut T,
        mut items: Vec<BufferedItem>,
        id_field: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Vec<BufferedWriteFailure>> + Send + 'a>> {
        Box::pin(async move {
            if items.is_empty() {
                return Vec::new();
            }
            let (operation, result) = match id_field {
                Some(id_field) => (
                    BufferedWriteKind::Upsert,
                    inner
                        .upsert(Self::values(&items), id_field.to_string())
                        .await,
                ),
                None => (
                    BufferedWriteKind::Insert,
                    inner.insert(Self::values(&items)).await,
                ),
            };
            let Err(error) = result else {
                return Vec::new();
            };
            if items.len() == 1 || is_batch_wide_failure(&error) {
                eprintln!(
                    "[BufferedVectorStore] Skipping {operation} of {} record(s): {error:#}",
                    items.len()
                );
                return Self::failures(&items, operation, &error);
            }
            eprintln!(
                "[BufferedVectorStore] {operation} of {} records failed, isolating the rejected rows: {error:#}",
                items.len()
            );
            let right = items.split_off(items.len() / 2);
            let mut failures = Self::divide_and_conquer(inner, items, id_field).await;
            failures.extend(Self::divide_and_conquer(inner, right, id_field).await);
            failures
        })
    }

    fn failures(
        items: &[BufferedItem],
        operation: BufferedWriteKind,
        error: &flow_like_types::Error,
    ) -> Vec<BufferedWriteFailure> {
        items
            .iter()
            .map(|item| BufferedWriteFailure {
                origin: item.origin.clone(),
                operation,
                error: format!("{error:#}"),
            })
            .collect()
    }

    /// A threshold flush also writes rows other nodes queued. Their failures stay
    /// recorded for completion and later reads; the enqueuing node only fails
    /// for its own rows.
    async fn enqueue(
        &mut self,
        items: Vec<Value>,
        id_field: Option<String>,
        origin: Option<BufferedWriteOrigin>,
    ) -> Result<()> {
        self.inner.ensure_writable()?;
        if self.inner.is_durably_managed() {
            return match id_field {
                Some(id_field) => self.inner.upsert(items, id_field).await,
                None => self.inner.insert(items).await,
            };
        }
        self.buffered_count += items.len();
        let items = items
            .into_iter()
            .map(|value| BufferedItem {
                value,
                origin: origin.clone(),
            })
            .collect();
        self.buffer.push(match id_field {
            Some(id_field) => BufferedOp::Upsert(items, id_field),
            None => BufferedOp::Insert(items),
        });
        self.flush_when_full(origin).await
    }

    async fn flush_when_full(&mut self, origin: Option<BufferedWriteOrigin>) -> Result<()> {
        if self.buffered_count < self.batch_size {
            return Ok(());
        }

        let Err(error) = self.flush_buffer().await else {
            return Ok(());
        };
        let own: Vec<_> = match (origin.as_ref(), error.downcast_ref::<BufferedWriteError>()) {
            (Some(origin), Some(report)) => report
                .failures
                .iter()
                .filter(|failure| failure.origin.as_ref() == Some(origin))
                .cloned()
                .collect(),
            _ => return Err(error),
        };
        if own.is_empty() {
            return Ok(());
        }
        Err(anyhow!(BufferedWriteError::new(own)))
    }

    pub async fn upsert_with_origin(
        &mut self,
        items: Vec<Value>,
        id_field: String,
        origin: BufferedWriteOrigin,
    ) -> Result<()> {
        self.enqueue(items, Some(id_field), Some(origin)).await
    }

    pub async fn insert_with_origin(
        &mut self,
        items: Vec<Value>,
        origin: BufferedWriteOrigin,
    ) -> Result<()> {
        self.enqueue(items, None, Some(origin)).await
    }

    /// Queues the rows of `batches` like [`Self::insert_with_origin`] queues JSON rows. At the
    /// flush they go as Arrow where the table takes them as they are, and as `rows` otherwise;
    /// a durably logged table takes `rows` now.
    pub async fn insert_batches_with_origin(
        &mut self,
        batches: Vec<RecordBatch>,
        rows: RenderRows,
        origin: BufferedWriteOrigin,
    ) -> Result<()> {
        self.inner.ensure_writable()?;
        if self.inner.is_durably_managed() {
            return self.inner.insert(rows()?).await;
        }
        let batches = BufferedBatches {
            batches,
            rows,
            origin: Some(origin.clone()),
        };
        self.buffered_count += batches.len();
        self.buffer.push(BufferedOp::InsertBatches(batches));
        self.flush_when_full(Some(origin)).await
    }
}

#[async_trait]
impl<T: VectorStore + InsertBatches + 'static> VectorStore for BufferedVectorStore<T> {
    fn is_durably_managed(&self) -> bool {
        self.inner.is_durably_managed()
    }

    fn ensure_writable(&self) -> Result<()> {
        self.inner.ensure_writable()
    }

    async fn vector_search(
        &self,
        vector: Vec<f64>,
        filter: Option<&str>,
        select: Option<Vec<String>>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Value>> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before reading"
            ));
        }
        self.inner
            .vector_search(vector, filter, select, limit, offset)
            .await
    }

    async fn fts_search(
        &self,
        text: &str,
        filter: Option<&str>,
        select: Option<Vec<String>>,
        fields: Option<Vec<String>>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Value>> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before reading"
            ));
        }
        self.inner
            .fts_search(text, filter, select, fields, limit, offset)
            .await
    }

    async fn hybrid_search(
        &self,
        vector: Vec<f64>,
        text: &str,
        filter: Option<&str>,
        select: Option<Vec<String>>,
        fields: Option<Vec<String>>,
        limit: usize,
        offset: usize,
        rerank: bool,
    ) -> Result<Vec<Value>> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before reading"
            ));
        }
        self.inner
            .hybrid_search(vector, text, filter, select, fields, limit, offset, rerank)
            .await
    }

    async fn filter(
        &self,
        filter: &str,
        select: Option<Vec<String>>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Value>> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before reading"
            ));
        }
        self.inner.filter(filter, select, limit, offset).await
    }

    async fn upsert(&mut self, items: Vec<Value>, id_field: String) -> Result<()> {
        self.enqueue(items, Some(id_field), None).await
    }

    async fn insert(&mut self, items: Vec<Value>) -> Result<()> {
        self.enqueue(items, None, None).await
    }

    async fn delete(&self, filter: &str) -> Result<()> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before deleting"
            ));
        }
        self.inner.delete(filter).await
    }

    async fn index(&self, column: &str, index_type: Option<&str>) -> Result<()> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before indexing"
            ));
        }
        self.inner.index(column, index_type).await
    }

    async fn optimize(&self, keep_versions: bool) -> Result<()> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before optimizing"
            ));
        }
        self.inner.optimize(keep_versions).await
    }

    async fn list(
        &self,
        select: Option<Vec<String>>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Value>> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before reading"
            ));
        }
        self.inner.list(select, limit, offset).await
    }

    async fn purge(&self) -> Result<()> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before purging"
            ));
        }
        self.inner.purge().await
    }

    async fn count(&self, filter: Option<String>) -> Result<usize> {
        if self.is_dirty() {
            return Err(anyhow!(
                "BufferedVectorStore has unflushed writes — call flush() before counting"
            ));
        }
        self.inner.count(filter).await
    }

    async fn schema(&self) -> Result<arrow_schema::Schema> {
        self.inner.schema().await
    }

    async fn flush(&mut self) -> Result<()> {
        self.flush_buffer().await
    }

    fn is_dirty(&self) -> bool {
        !self.buffer.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::databases::vector::schema::TableInputRejected;
    use arrow_schema::{DataType, Field};
    use flow_like_types::json::json;

    /// Rejects every batch holding a row flagged `bad`, or every write during an outage.
    /// Arrow rows meet `arrow`; taken, they are written as their JSON rows.
    #[derive(Default)]
    struct ScriptedStore {
        attempts: usize,
        outage: bool,
        written: Vec<Value>,
        arrow: ArrowReply,
        arrow_writes: usize,
        durable: bool,
    }

    #[derive(Clone, Copy, Default)]
    enum ArrowReply {
        #[default]
        Decline,
        Take,
        Reject,
        Outage,
    }

    impl ScriptedStore {
        fn write(&mut self, items: Vec<Value>) -> Result<()> {
            self.attempts += 1;
            if self.outage {
                return Err(outage());
            }
            if items.iter().any(|item| item["bad"] == json!(true)) {
                return Err(TableInputRejected("row rejected".to_string()).into());
            }
            self.written.extend(items);
            Ok(())
        }
    }

    fn outage() -> flow_like_types::Error {
        object_store::Error::Generic {
            store: "test",
            source: "credentials expired".into(),
        }
        .into()
    }

    #[async_trait]
    impl InsertBatches for ScriptedStore {
        async fn insert_batches(&mut self, batches: &[RecordBatch]) -> Result<bool> {
            match self.arrow {
                ArrowReply::Decline => Ok(false),
                ArrowReply::Take => {
                    self.arrow_writes += 1;
                    for batch in batches {
                        self.written
                            .extend(crate::arrow_utils::record_batch_to_value(batch)?);
                    }
                    Ok(true)
                }
                ArrowReply::Reject => Err(TableInputRejected("arrow rejected".into()).into()),
                ArrowReply::Outage => Err(outage()),
            }
        }
    }

    #[async_trait]
    impl VectorStore for ScriptedStore {
        fn is_durably_managed(&self) -> bool {
            self.durable
        }

        async fn vector_search(
            &self,
            _: Vec<f64>,
            _: Option<&str>,
            _: Option<Vec<String>>,
            _: usize,
            _: usize,
        ) -> Result<Vec<Value>> {
            unimplemented!()
        }

        async fn fts_search(
            &self,
            _: &str,
            _: Option<&str>,
            _: Option<Vec<String>>,
            _: Option<Vec<String>>,
            _: usize,
            _: usize,
        ) -> Result<Vec<Value>> {
            unimplemented!()
        }

        async fn hybrid_search(
            &self,
            _: Vec<f64>,
            _: &str,
            _: Option<&str>,
            _: Option<Vec<String>>,
            _: Option<Vec<String>>,
            _: usize,
            _: usize,
            _: bool,
        ) -> Result<Vec<Value>> {
            unimplemented!()
        }

        async fn filter(
            &self,
            _: &str,
            _: Option<Vec<String>>,
            _: usize,
            _: usize,
        ) -> Result<Vec<Value>> {
            unimplemented!()
        }

        async fn upsert(&mut self, items: Vec<Value>, _: String) -> Result<()> {
            self.write(items)
        }

        async fn insert(&mut self, items: Vec<Value>) -> Result<()> {
            self.write(items)
        }

        async fn delete(&self, _: &str) -> Result<()> {
            unimplemented!()
        }

        async fn index(&self, _: &str, _: Option<&str>) -> Result<()> {
            unimplemented!()
        }

        async fn optimize(&self, _: bool) -> Result<()> {
            unimplemented!()
        }

        async fn list(&self, _: Option<Vec<String>>, _: usize, _: usize) -> Result<Vec<Value>> {
            unimplemented!()
        }

        async fn purge(&self) -> Result<()> {
            unimplemented!()
        }

        async fn count(&self, _: Option<String>) -> Result<usize> {
            unimplemented!()
        }

        async fn schema(&self) -> Result<Schema> {
            Ok(Schema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::new("bad", DataType::Boolean, false),
            ]))
        }
    }

    fn rows(count: i64, bad: impl Fn(i64) -> bool) -> Vec<Value> {
        (0..count)
            .map(|id| json!({"id": id, "bad": bad(id)}))
            .collect()
    }

    fn origin(node: &str) -> BufferedWriteOrigin {
        BufferedWriteOrigin::new(Arc::from(node), None)
    }

    #[tokio::test]
    async fn rejected_rows_are_isolated_and_the_rest_written() -> Result<()> {
        let mut db = BufferedVectorStore::new(ScriptedStore::default(), 1000);
        db.upsert(rows(64, |id| id == 7 || id == 40), "id".into())
            .await?;

        let error = db.flush().await.expect_err("two rows are rejected");
        let report = error.downcast_ref::<BufferedWriteError>().unwrap();
        assert_eq!(report.failures.len(), 2);
        assert_eq!(db.inner().written.len(), 62);
        Ok(())
    }

    #[tokio::test]
    async fn a_batch_wide_failure_is_attempted_once() -> Result<()> {
        let store = ScriptedStore {
            outage: true,
            ..ScriptedStore::default()
        };
        let mut db = BufferedVectorStore::new(store, 1000);
        db.upsert(rows(64, |_| false), "id".into()).await?;
        db.insert(rows(64, |_| false)).await?;

        let error = db.flush().await.expect_err("storage is down");
        let report = error.downcast_ref::<BufferedWriteError>().unwrap();
        assert_eq!(report.failures.len(), 128);
        assert_eq!(db.inner().attempts, 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_zero_batch_size_writes_every_call_through() -> Result<()> {
        let mut db = BufferedVectorStore::new(ScriptedStore::default(), 0);
        db.insert(rows(1, |_| false)).await?;
        assert!(!db.is_dirty());
        assert_eq!(db.inner().written.len(), 1);

        db.upsert(rows(3, |_| false), "id".into()).await?;
        assert!(!db.is_dirty());
        assert_eq!(db.inner().attempts, 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_threshold_flush_fails_only_the_node_whose_rows_were_rejected() -> Result<()> {
        let mut db = BufferedVectorStore::new(ScriptedStore::default(), 2);
        db.upsert_with_origin(rows(1, |_| true), "id".into(), origin("rejected"))
            .await?;

        db.insert_with_origin(vec![json!({"id": 5, "bad": false})], origin("trigger"))
            .await
            .expect("the triggering node's own row was written");

        let report = db
            .write_failure_report()
            .expect("the rejection stays recorded");
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].origin, Some(origin("rejected")));

        db.take_write_failures();
        let error = db
            .insert_with_origin(
                vec![json!({"id": 6, "bad": true}), json!({"id": 7, "bad": true})],
                origin("trigger"),
            )
            .await
            .expect_err("the triggering node's own rows were rejected");
        let report = error.downcast_ref::<BufferedWriteError>().unwrap();
        assert_eq!(report.failures.len(), 2);
        Ok(())
    }

    /// Arrow rows of `ids`, flagged `bad` where `bad` holds, with a counter of how often their
    /// JSON rows were rendered.
    fn arrow_rows(
        ids: std::ops::Range<i64>,
        bad: impl Fn(i64) -> bool,
    ) -> (
        Vec<RecordBatch>,
        RenderRows,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let batch = RecordBatch::try_from_iter([
            (
                "id",
                Arc::new(arrow_array::Int64Array::from_iter_values(ids.clone()))
                    as arrow_array::ArrayRef,
            ),
            (
                "bad",
                Arc::new(arrow_array::BooleanArray::from(
                    ids.map(&bad).collect::<Vec<_>>(),
                )),
            ),
        ])
        .unwrap();
        let renders = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rendered = batch.clone();
        let counter = renders.clone();
        let rows: RenderRows = Arc::new(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            crate::arrow_utils::record_batch_to_value(&rendered)
        });
        (vec![batch], rows, renders)
    }

    fn renders(counter: &std::sync::atomic::AtomicUsize) -> usize {
        counter.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn written_ids(store: &ScriptedStore) -> Vec<i64> {
        store
            .written
            .iter()
            .map(|row| row["id"].as_i64().unwrap())
            .collect()
    }

    #[tokio::test]
    async fn arrow_rows_keep_their_place_among_json_rows() -> Result<()> {
        for (reply, arrow_writes, rendered) in
            [(ArrowReply::Take, 1, 0), (ArrowReply::Decline, 0, 1)]
        {
            let store = ScriptedStore {
                arrow: reply,
                ..ScriptedStore::default()
            };
            let mut db = BufferedVectorStore::new(store, 1000);
            db.insert(vec![json!({"id": 0, "bad": false})]).await?;
            let (batches, rows, counter) = arrow_rows(1..3, |_| false);
            db.insert_batches_with_origin(batches, rows, origin("arrow"))
                .await?;
            db.insert(vec![json!({"id": 3, "bad": false})]).await?;
            assert_eq!(db.pending_write_origins(), vec![origin("arrow")]);

            db.flush().await?;
            assert_eq!(written_ids(db.inner()), vec![0, 1, 2, 3]);
            assert_eq!(db.inner().arrow_writes, arrow_writes);
            assert_eq!(renders(&counter), rendered);
        }
        Ok(())
    }

    #[tokio::test]
    async fn rejected_arrow_rows_go_as_json_rows_and_the_bad_row_is_isolated() -> Result<()> {
        let store = ScriptedStore {
            arrow: ArrowReply::Reject,
            ..ScriptedStore::default()
        };
        let mut db = BufferedVectorStore::new(store, 1000);
        let (batches, rows, counter) = arrow_rows(0..8, |id| id == 3);
        db.insert_batches_with_origin(batches, rows, origin("arrow"))
            .await?;

        let error = db.flush().await.expect_err("row 3 is rejected");
        let report = error.downcast_ref::<BufferedWriteError>().unwrap();
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].origin, Some(origin("arrow")));
        assert_eq!(written_ids(db.inner()), vec![0, 1, 2, 4, 5, 6, 7]);
        assert_eq!(renders(&counter), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_batch_wide_arrow_failure_fails_the_rows_once() -> Result<()> {
        let store = ScriptedStore {
            arrow: ArrowReply::Outage,
            ..ScriptedStore::default()
        };
        let mut db = BufferedVectorStore::new(store, 1000);
        let (batches, rows, counter) = arrow_rows(0..8, |_| false);
        db.insert_batches_with_origin(batches, rows, origin("arrow"))
            .await?;

        let error = db.flush().await.expect_err("storage is down");
        let report = error.downcast_ref::<BufferedWriteError>().unwrap();
        assert_eq!(report.failures.len(), 8);
        assert!(
            report
                .failures
                .iter()
                .all(|failure| failure.origin == Some(origin("arrow")))
        );
        assert_eq!(renders(&counter), 0);
        assert_eq!(db.inner().attempts, 0);
        Ok(())
    }

    #[tokio::test]
    async fn rows_that_fail_to_render_fail_with_their_origin() -> Result<()> {
        let mut db = BufferedVectorStore::new(ScriptedStore::default(), 1000);
        let (batches, _, _) = arrow_rows(0..4, |_| false);
        let rows: RenderRows = Arc::new(|| Err(anyhow!("buffers disagree with their type")));
        db.insert_batches_with_origin(batches, rows, origin("arrow"))
            .await?;

        let error = db.flush().await.expect_err("the rows cannot render");
        let report = error.downcast_ref::<BufferedWriteError>().unwrap();
        assert_eq!(report.failures.len(), 4);
        assert!(report.failures[0].error.contains("buffers disagree"));
        assert_eq!(report.failures[0].origin, Some(origin("arrow")));
        Ok(())
    }

    #[tokio::test]
    async fn arrow_rows_count_toward_the_threshold() -> Result<()> {
        let store = ScriptedStore {
            arrow: ArrowReply::Take,
            ..ScriptedStore::default()
        };
        let mut db = BufferedVectorStore::new(store, 4);
        let (batches, rows, _) = arrow_rows(0..2, |_| false);
        db.insert_batches_with_origin(batches, rows, origin("a"))
            .await?;
        assert!(db.is_dirty());
        let (batches, rows, _) = arrow_rows(2..4, |_| false);
        db.insert_batches_with_origin(batches, rows, origin("b"))
            .await?;
        assert!(!db.is_dirty());
        assert_eq!(written_ids(db.inner()), vec![0, 1, 2, 3]);
        Ok(())
    }

    #[tokio::test]
    async fn a_durably_logged_table_takes_the_json_rows_now() -> Result<()> {
        let store = ScriptedStore {
            arrow: ArrowReply::Take,
            durable: true,
            ..ScriptedStore::default()
        };
        let mut db = BufferedVectorStore::new(store, 1000);
        let (batches, rows, counter) = arrow_rows(0..3, |_| false);
        db.insert_batches_with_origin(batches, rows, origin("arrow"))
            .await?;

        assert!(!db.is_dirty());
        assert_eq!(written_ids(db.inner()), vec![0, 1, 2]);
        assert_eq!(db.inner().arrow_writes, 0);
        assert_eq!(renders(&counter), 1);
        Ok(())
    }

    #[test]
    fn upserts_without_a_key_are_never_merged() {
        let items = [
            json!({"id": null}),
            json!({"id": null}),
            json!({"name": "x"}),
        ]
        .into_iter()
        .map(|value| BufferedItem {
            value,
            origin: None,
        })
        .collect();

        let kept = BufferedVectorStore::<ScriptedStore>::dedupe_upsert_items(items, "id", true);

        assert_eq!(kept.len(), 3);
    }

    #[test]
    fn numeric_keys_merge_by_value_unless_the_key_column_is_an_integer() {
        let items = || {
            [
                json!({"id": 1, "v": "first"}),
                json!({"id": 1.0, "v": "last"}),
            ]
            .into_iter()
            .map(|value| BufferedItem {
                value,
                origin: None,
            })
            .collect::<Vec<_>>()
        };

        let by_value =
            BufferedVectorStore::<ScriptedStore>::dedupe_upsert_items(items(), "id", true);
        assert_eq!(by_value.len(), 1);
        assert_eq!(by_value[0].value["v"], json!("last"));

        let integer_column =
            BufferedVectorStore::<ScriptedStore>::dedupe_upsert_items(items(), "id", false);
        assert_eq!(integer_column.len(), 2);
    }
}
