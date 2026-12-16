use super::*;
use crate::arrow_utils::record_batch_to_value;
use crate::databases::vector::VectorStore;
use crate::databases::vector::lancedb::LanceDBVectorStore;
use arrow::compute::{cast, concat_batches};
use arrow_array::builder::{ListBuilder, StringBuilder};
use arrow_array::types::{Int32Type, UInt8Type};
use arrow_array::{
    BooleanArray, Date32Array, Decimal128Array, DictionaryArray, DurationSecondArray,
    FixedSizeBinaryArray, FixedSizeListArray, Float32Array, Float64Array, Int16Array, Int32Array,
    Int64Array, LargeBinaryArray, ListArray, StringArray, StringViewArray, StructArray,
    TimestampMicrosecondArray, TimestampMillisecondArray, TimestampSecondArray, UInt8Array,
    UInt32Array, UInt64Array,
};
use arrow_schema::TimeUnit;
use flow_like_types::Value;
use futures::TryStreamExt;
use lancedb::query::ExecutableQuery;
use std::path::PathBuf;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "flow-like-batch-input-{}",
            flow_like_types::create_id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    async fn store(&self, table: &str) -> LanceDBVectorStore {
        LanceDBVectorStore::new(self.0.clone(), table.to_string())
            .await
            .unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn batch(columns: Vec<(&str, ArrayRef)>) -> RecordBatch {
    RecordBatch::try_from_iter(columns).unwrap()
}

fn json_rows(batches: &[RecordBatch]) -> Vec<Value> {
    batches
        .iter()
        .flat_map(|batch| record_batch_to_value(batch).unwrap())
        .collect()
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
    concat_batches(&table.schema().await.unwrap(), &batches).unwrap()
}

/// Where the table the Arrow path wrote differs from the one the JSON path wrote: a column's
/// type, nullability or values.
fn differences(arrow: &RecordBatch, json: &RecordBatch) -> Vec<String> {
    let mut differences = Vec::new();
    let names = |batch: &RecordBatch| -> Vec<String> {
        batch
            .schema()
            .fields()
            .iter()
            .map(|field| field.name().clone())
            .collect()
    };
    if names(arrow) != names(json) {
        differences.push(format!("columns {:?} != {:?}", names(arrow), names(json)));
        return differences;
    }
    for (index, field) in arrow.schema().fields().iter().enumerate() {
        let other = json.schema().field(index).clone();
        if field.data_type() != other.data_type() {
            differences.push(format!(
                "{}: type {} != {}",
                field.name(),
                field.data_type(),
                other.data_type()
            ));
            continue;
        }
        if field.is_nullable() != other.is_nullable() {
            differences.push(format!(
                "{}: nullable {} != {}",
                field.name(),
                field.is_nullable(),
                other.is_nullable()
            ));
        }
        if arrow.column(index).as_ref() != json.column(index).as_ref() {
            differences.push(format!(
                "{}: {:?} != {:?}",
                field.name(),
                arrow.column(index),
                json.column(index)
            ));
        }
    }
    differences
}

fn float16(values: &[f32]) -> ArrayRef {
    cast(&Float32Array::from(values.to_vec()), &DataType::Float16).unwrap()
}

fn vector(rows: &[Option<[f32; 3]>]) -> ArrayRef {
    Arc::new(
        FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
            rows.iter()
                .map(|row| row.map(|values| values.map(Some).to_vec())),
            3,
        ),
    )
}

fn labels(rows: &[Option<&[&str]>]) -> ArrayRef {
    let mut builder = ListBuilder::new(StringBuilder::new());
    for row in rows {
        match row {
            Some(values) => {
                for value in *values {
                    builder.values().append_value(value);
                }
                builder.append(true);
            }
            None => builder.append(false),
        }
    }
    Arc::new(builder.finish())
}

fn existing_schema() -> Schema {
    let vector = DataType::FixedSizeList(Arc::new(Field::new("item", DataType::Float32, true)), 3);
    let labels = DataType::List(Arc::new(Field::new("item", DataType::Utf8, true)));
    Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("count", DataType::UInt64, true),
        Field::new("score", DataType::Float64, true),
        Field::new("name", DataType::Utf8, true),
        Field::new("tag", DataType::Utf8, true),
        Field::new("big", DataType::LargeUtf8, true),
        Field::new("blob", DataType::Binary, true),
        Field::new("flag", DataType::Boolean, true),
        Field::new("day", DataType::Date32, true),
        Field::new(
            "at",
            DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())),
            true,
        ),
        Field::new("price", DataType::Decimal128(10, 2), true),
        Field::new("labels", labels, true),
        Field::new("vector", vector, true),
        Field::new("note", DataType::Utf8, true),
    ])
}

/// A read's rows for the existing table: narrower types it widens, a search's `_distance`, and
/// no `note`.
fn existing_rows() -> RecordBatch {
    batch(vec![
        (
            "id",
            Arc::new(Int32Array::from(vec![0, 1, 2, -3])) as ArrayRef,
        ),
        (
            "count",
            Arc::new(UInt8Array::from(vec![Some(1), None, Some(255), Some(0)])),
        ),
        (
            "score",
            Arc::new(Float32Array::from(vec![
                Some(0.1),
                Some(-2.5),
                None,
                Some(1e-7),
            ])),
        ),
        (
            "name",
            Arc::new(StringViewArray::from(vec![
                Some("Ada"),
                None,
                Some("a longer name than twelve bytes"),
                Some(""),
            ])),
        ),
        (
            "tag",
            Arc::new(
                vec![Some("x"), Some("y"), None, Some("x")]
                    .into_iter()
                    .collect::<DictionaryArray<Int32Type>>(),
            ),
        ),
        (
            "big",
            Arc::new(StringArray::from(vec![Some("b0"), Some("b1"), None, None])),
        ),
        (
            "blob",
            Arc::new(LargeBinaryArray::from_opt_vec(vec![
                Some(b"\x00\x01".as_slice()),
                None,
                Some(b"".as_slice()),
                Some(b"\xff".as_slice()),
            ])),
        ),
        (
            "flag",
            Arc::new(BooleanArray::from(vec![
                Some(true),
                None,
                Some(false),
                Some(true),
            ])),
        ),
        (
            "day",
            Arc::new(Date32Array::from(vec![
                Some(19_723),
                None,
                Some(0),
                Some(-1),
            ])),
        ),
        (
            "at",
            Arc::new(
                TimestampMillisecondArray::from(vec![
                    Some(1_704_067_200_123),
                    None,
                    Some(0),
                    Some(1_704_067_200_000),
                ])
                .with_timezone("UTC"),
            ),
        ),
        (
            "price",
            Arc::new(
                Decimal128Array::from(vec![Some(1234), None, Some(-5), Some(0)])
                    .with_precision_and_scale(10, 2)
                    .unwrap(),
            ),
        ),
        (
            "labels",
            labels(&[Some(&["a", "b"][..]), None, Some(&[][..]), Some(&["c"][..])]),
        ),
        (
            "vector",
            vector(&[
                Some([0.5, 1.0, -1.5]),
                Some([0.1, 0.2, 0.3]),
                None,
                Some([3.0, 2.0, 1.0]),
            ]),
        ),
        (
            "_distance",
            Arc::new(Float32Array::from(vec![0.0, 0.5, 1.0, 1.5])),
        ),
    ])
}

#[tokio::test]
async fn an_existing_table_stores_arrow_rows_as_it_stores_their_json_rows() -> Result<()> {
    let scratch = Scratch::new();
    let rows = vec![existing_rows(), existing_rows().slice(1, 2)];
    let mut arrow = scratch.store("arrow").await;
    let mut json = scratch.store("json").await;
    arrow.create_empty_table(existing_schema(), false).await?;
    json.create_empty_table(existing_schema(), false).await?;

    assert!(
        arrow.insert_batches(&rows).await?,
        "the batches fit the table"
    );
    json.insert(json_rows(&rows)).await?;

    let differences = differences(&stored(&arrow).await, &stored(&json).await);
    assert!(differences.is_empty(), "{differences:#?}");
    Ok(())
}

fn new_table_rows() -> RecordBatch {
    let point = StructArray::from(vec![
        (
            Arc::new(Field::new("x", DataType::Float32, true)),
            Arc::new(Float32Array::from(vec![Some(1.5), None, Some(-0.25)])) as ArrayRef,
        ),
        (
            Arc::new(Field::new("label", DataType::Utf8, true)),
            Arc::new(StringArray::from(vec![Some("p"), Some("q"), None])) as ArrayRef,
        ),
    ]);
    batch(vec![
        ("id", Arc::new(Int32Array::from(vec![1, 2, 3])) as ArrayRef),
        (
            "small",
            Arc::new(Int16Array::from(vec![Some(-4), None, Some(7)])),
        ),
        ("wide", Arc::new(UInt32Array::from(vec![0, 7, u32::MAX]))),
        ("huge", Arc::new(UInt64Array::from(vec![0, 1, u64::MAX]))),
        (
            "score",
            Arc::new(Float32Array::from(vec![Some(0.1), Some(2.0), None])),
        ),
        (
            "exact",
            Arc::new(Float64Array::from(vec![0.1, -1.0, 1e300])),
        ),
        (
            "name",
            Arc::new(StringViewArray::from(vec![Some("a"), None, Some("c")])),
        ),
        (
            "tag",
            Arc::new(
                vec![Some("x"), Some("y"), Some("x")]
                    .into_iter()
                    .collect::<DictionaryArray<UInt8Type>>(),
            ),
        ),
        (
            "blob",
            Arc::new(
                FixedSizeBinaryArray::try_from_sparse_iter_with_size(
                    vec![Some(vec![1u8, 2]), None, Some(vec![255, 0])].into_iter(),
                    2,
                )
                .unwrap(),
            ),
        ),
        (
            "flag",
            Arc::new(BooleanArray::from(vec![true, false, true])),
        ),
        (
            "day",
            Arc::new(Date32Array::from(vec![Some(19_723), Some(0), None])),
        ),
        (
            "at",
            Arc::new(
                TimestampMicrosecondArray::from(vec![Some(1_704_067_200_123_456), None, Some(0)])
                    .with_timezone("UTC"),
            ),
        ),
        (
            "local",
            Arc::new(TimestampSecondArray::from(vec![1_704_067_200, 0, 1])),
        ),
        (
            "price",
            Arc::new(
                Decimal128Array::from(vec![Some(1234), None, Some(-5)])
                    .with_precision_and_scale(10, 2)
                    .unwrap(),
            ),
        ),
        (
            "ints",
            Arc::new(ListArray::from_iter_primitive::<Int32Type, _, _>(vec![
                Some(vec![Some(1), Some(2)]),
                None,
                Some(vec![]),
            ])),
        ),
        ("point", Arc::new(point)),
        (
            "vector",
            Arc::new(ListArray::from_iter_primitive::<Float64Type, _, _>(vec![
                None,
                Some(vec![Some(1.0), Some(2.0), Some(3.0)]),
                Some(vec![Some(0.5), Some(0.25), Some(0.125)]),
            ])),
        ),
    ])
}

#[tokio::test]
async fn a_new_table_keeps_each_columns_kind_at_full_width() -> Result<()> {
    let scratch = Scratch::new();
    let mut arrow = scratch.store("arrow").await;
    assert!(arrow.insert_batches(&[new_table_rows()]).await?);

    let float32_item = Arc::new(Field::new("item", DataType::Float32, true));
    let expected = Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("small", DataType::Int64, true),
        Field::new("wide", DataType::Int64, false),
        Field::new("huge", DataType::UInt64, false),
        Field::new("score", DataType::Float64, true),
        Field::new("exact", DataType::Float64, false),
        Field::new("name", DataType::Utf8, true),
        Field::new("tag", DataType::Utf8, false),
        Field::new("blob", DataType::Binary, true),
        Field::new("flag", DataType::Boolean, false),
        Field::new("day", DataType::Date32, true),
        Field::new(
            "at",
            DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
            true,
        ),
        Field::new("local", DataType::Timestamp(TimeUnit::Second, None), false),
        Field::new("price", DataType::Decimal128(10, 2), true),
        Field::new(
            "ints",
            DataType::List(Arc::new(Field::new("item", DataType::Int64, true))),
            true,
        ),
        Field::new(
            "point",
            DataType::Struct(Fields::from(vec![
                Field::new("x", DataType::Float64, true),
                Field::new("label", DataType::Utf8, true),
            ])),
            false,
        ),
        Field::new("vector", DataType::FixedSizeList(float32_item, 3), true),
    ]);
    let table = stored(&arrow).await;
    let fields = |schema: &Schema| -> Vec<(String, DataType, bool)> {
        schema
            .fields()
            .iter()
            .map(|field| {
                (
                    field.name().clone(),
                    field.data_type().clone(),
                    field.is_nullable(),
                )
            })
            .collect()
    };
    assert_eq!(fields(&table.schema()), fields(&expected));
    assert_eq!(
        record_batch_to_value(&table)?,
        record_batch_to_value(&for_new_table(&[new_table_rows()]).unwrap()[0])?
    );
    Ok(())
}

/// The new table the JSON path makes of the same rows, through the buffer as the nodes write.
/// Its integers are `Int64` as the Arrow path's are, `small`'s -4 and 7 included, and
/// `huge` keeps `UInt64` for its value above `i64::MAX`.
#[tokio::test]
async fn a_new_table_reads_back_as_the_json_path_stores_it_with_kinds_kept() -> Result<()> {
    let scratch = Scratch::new();
    let source = new_table_rows();
    let mut arrow = scratch.store("arrow").await;
    assert!(arrow.insert_batches(std::slice::from_ref(&source)).await?);
    let mut json = crate::databases::vector::buffered::BufferedVectorStore::new(
        scratch.store("json").await,
        1000,
    );
    json.insert(json_rows(std::slice::from_ref(&source)))
        .await?;
    json.flush().await?;

    let arrow = stored(&arrow).await;
    let json = stored(json.inner()).await;
    let arrow_rows = record_batch_to_value(&arrow)?;
    let json_rows = record_batch_to_value(&json)?;
    assert_eq!(arrow_rows.len(), 3);
    assert_eq!(json_rows.len(), 3);
    for row in &json_rows {
        let same = arrow_rows
            .iter()
            .find(|arrow| arrow["id"] == row["id"])
            .unwrap();
        assert_eq!(same, row, "a reader sees the row the JSON path stored");
    }

    let mut kept = Vec::new();
    for field in arrow.schema_ref().fields() {
        let other = json.schema().field_with_name(field.name())?.clone();
        assert_eq!(
            field.is_nullable(),
            other.is_nullable(),
            "{} is nullable as the JSON path makes it",
            field.name()
        );
        if field.data_type() != other.data_type() {
            kept.push(field.name().as_str());
        }
    }
    assert_eq!(
        kept,
        [
            "name", "tag", "day", "at", "local", "price", "ints", "point"
        ],
        "text is Utf8, dates, timestamps and decimals keep their kind, \
         and a list or struct keeps its children's"
    );
    Ok(())
}

#[tokio::test]
async fn rows_a_table_cannot_take_as_they_are_are_left_to_their_json_rows() -> Result<()> {
    let scratch = Scratch::new();
    let mut store = scratch.store("t").await;
    assert!(
        !store
            .insert_batches(&[batch(vec![("h", float16(&[0.5]))])])
            .await?
    );
    assert!(
        !store.table_exists().await?,
        "a declined write creates nothing"
    );

    store.create_empty_table(existing_schema(), false).await?;
    let version = store.raw().await?.version().await?;
    let nan = batch(vec![
        ("id", Arc::new(Int64Array::from(vec![1])) as ArrayRef),
        ("score", Arc::new(Float64Array::from(vec![f64::NAN]))),
    ]);
    assert!(!store.insert_batches(&[nan]).await?);
    assert_eq!(store.raw().await?.version().await?, version);

    let empty = existing_rows().slice(0, 0);
    assert!(!store.insert_batches(&[empty]).await?);
    assert_eq!(store.raw().await?.version().await?, version);
    Ok(())
}

fn table_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("score", DataType::Float32, true),
        Field::new("note", DataType::Utf8, true),
    ]))
}

fn fits(columns: Vec<(&str, ArrayRef)>) -> bool {
    fit_to_table(&[batch(columns)], &table_schema()).is_some()
}

#[test]
fn an_existing_table_takes_only_columns_that_keep_every_value() {
    let id = || Arc::new(Int64Array::from(vec![1, 2])) as ArrayRef;
    assert!(fits(vec![("id", id())]));
    assert!(fits(vec![
        ("id", Arc::new(Int32Array::from(vec![1, 2]))),
        ("_score", Arc::new(Float32Array::from(vec![0.5, 1.0]))),
    ]));
    assert!(
        !fits(vec![(
            "score",
            Arc::new(Float32Array::from(vec![0.5, 1.0]))
        )]),
        "a missing non-nullable column"
    );
    assert!(
        !fits(vec![("id", id()), ("extra", id())]),
        "a column the table lacks"
    );
    assert!(
        !fits(vec![("id", id()), ("id", id())]),
        "a column given twice"
    );
    assert!(
        !fits(vec![(
            "id",
            Arc::new(Int64Array::from(vec![Some(1), None]))
        )]),
        "a null in a non-nullable column"
    );
    assert!(
        !fits(vec![
            ("id", id()),
            ("score", Arc::new(Float64Array::from(vec![0.5, 1.0])))
        ]),
        "a narrowing"
    );
    assert!(fits(vec![("id", Arc::new(UInt64Array::from(vec![1, 2])))]));
    assert!(
        !fits(vec![("id", Arc::new(UInt64Array::from(vec![1, u64::MAX])))]),
        "a value above i64::MAX"
    );
    assert!(
        !fits(vec![
            ("id", id()),
            (
                "score",
                Arc::new(Float32Array::from(vec![f32::INFINITY, 1.0]))
            )
        ]),
        "a value its JSON row renders as null"
    );
    assert!(
        !fits(vec![
            ("id", id()),
            ("note", Arc::new(Int64Array::from(vec![1, 2])))
        ]),
        "a number into text"
    );
}

fn unsigned_ids() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("id", DataType::UInt64, false),
        Field::new("score", DataType::Float64, true),
    ]))
}

#[test]
fn integers_of_another_type_fit_when_every_value_does() {
    let fit = |column: ArrayRef| fit_to_table(&[batch(vec![("id", column)])], &unsigned_ids());
    let fitted = fit(Arc::new(Int64Array::from(vec![0, 7, i64::MAX]))).unwrap();
    assert_eq!(
        fitted[0]
            .column(0)
            .as_primitive::<arrow_array::types::UInt64Type>()
            .values(),
        &[0, 7, i64::MAX as u64]
    );
    assert!(fit(Arc::new(Int32Array::from(vec![3]))).is_some());
    assert!(
        fit(Arc::new(Int64Array::from(vec![7, -1]))).is_none(),
        "a negative value"
    );
    assert!(
        fit(Arc::new(Float64Array::from(vec![7.0]))).is_none(),
        "a float"
    );
}

/// A table the JSON path made before its integers were `Int64` takes a query's `Int64` rows as
/// they are, and leaves rows with a negative id to their JSON rows, which it rejects.
#[tokio::test]
async fn an_unsigned_table_takes_signed_rows_without_a_negative() -> Result<()> {
    let scratch = Scratch::new();
    let mut store = scratch.store("t").await;
    store
        .create_empty_table(unsigned_ids().as_ref().clone(), false)
        .await?;
    let rows = |ids: Vec<i64>| {
        batch(vec![
            ("id", Arc::new(Int64Array::from(ids)) as ArrayRef),
            ("score", Arc::new(Float64Array::from(vec![0.5, 1.5]))),
        ])
    };
    assert!(store.insert_batches(&[rows(vec![3, 4])]).await?);
    let version = store.raw().await?.version().await?;
    assert!(!store.insert_batches(&[rows(vec![5, -6])]).await?);
    assert_eq!(store.raw().await?.version().await?, version);

    let stored = stored(&store).await;
    assert_eq!(
        stored.schema().field_with_name("id")?.data_type(),
        &DataType::UInt64
    );
    assert_eq!(
        record_batch_to_value(&stored)?,
        vec![
            flow_like_types::json::json!({ "id": 3, "score": 0.5 }),
            flow_like_types::json::json!({ "id": 4, "score": 1.5 }),
        ]
    );
    Ok(())
}

#[test]
fn float_lists_fit_a_fixed_size_float32_list_of_their_length() {
    let float32_item = Arc::new(Field::new("item", DataType::Float32, true));
    let schema = Arc::new(Schema::new(vec![Field::new(
        "vector",
        DataType::FixedSizeList(float32_item, 3),
        true,
    )]));
    let fit = |column: ArrayRef| fit_to_table(&[batch(vec![("vector", column)])], &schema);
    let floats = |rows: Vec<Option<Vec<Option<f64>>>>| -> ArrayRef {
        Arc::new(ListArray::from_iter_primitive::<Float64Type, _, _>(rows))
    };

    let fitted = fit(floats(vec![Some(vec![Some(0.1), Some(1e-3), None]), None])).unwrap();
    let fitted = fitted[0].column(0).as_fixed_size_list();
    assert!(fitted.is_null(1));
    let values = fitted.value(0);
    let values = values.as_primitive::<Float32Type>();
    assert_eq!(values.value(0), 0.1f64 as f32);
    assert_eq!(values.value(1), 1e-3f64 as f32);
    assert!(values.is_null(2));

    assert!(
        fit(floats(vec![Some(vec![Some(1.0), Some(2.0)])])).is_none(),
        "a row of another length"
    );
    assert!(
        fit(Arc::new(ListArray::from_iter_primitive::<Int32Type, _, _>(
            vec![Some(vec![Some(1), Some(2), Some(3)])]
        )))
        .is_none(),
        "integers"
    );
}

#[test]
fn a_new_table_is_made_only_of_kinds_it_keeps() {
    let id = || Arc::new(Int64Array::from(vec![1, 2])) as ArrayRef;
    let new = |columns: Vec<(&str, ArrayRef)>| for_new_table(&[batch(columns)]).is_some();
    assert!(new(vec![("id", id())]));
    assert!(
        !new(vec![("id", id()), ("id", id())]),
        "a column given twice"
    );
    assert!(
        !new(vec![("h", float16(&[1.0, 0.0]))]),
        "Float16 renders through its decimal string"
    );
    assert!(
        !new(vec![("d", Arc::new(DurationSecondArray::from(vec![1, 2])))]),
        "a duration"
    );
    assert!(
        !new(vec![(
            "vector",
            Arc::new(ListArray::from_iter_primitive::<Float64Type, _, _>(vec![
                None::<Vec<Option<f64>>>,
                Some(vec![])
            ]))
        )]),
        "a vector with no length"
    );
    let offset = TimestampSecondArray::from(vec![Some(7_200), None]).with_timezone("+02:00");
    let normalized = for_new_table(&[batch(vec![("at", Arc::new(offset) as ArrayRef)])]).unwrap();
    assert_eq!(
        normalized[0].column(0).data_type(),
        &DataType::Timestamp(TimeUnit::Second, Some("UTC".into()))
    );
    assert_eq!(
        normalized[0]
            .column(0)
            .as_primitive::<arrow_array::types::TimestampSecondType>()
            .value(0),
        7_200,
        "the same instant"
    );
    let mixed = [
        batch(vec![("id", id())]),
        batch(vec![(
            "id",
            Arc::new(Int32Array::from(vec![1])) as ArrayRef,
        )]),
    ];
    assert!(for_new_table(&mixed).is_none(), "batches of two schemas");
}

struct Unreachable;

#[flow_like_types::async_trait]
impl crate::databases::vector::lancedb::LogicalTableMutationAdapter for Unreachable {
    async fn apply(
        &self,
        _: crate::databases::vector::lancedb::LogicalTableMutation,
    ) -> Result<crate::databases::vector::lancedb::LocalWriteReceipt> {
        unreachable!("the Arrow path never writes to a durably logged table")
    }

    async fn read_table(&self) -> Result<Option<lancedb::Table>> {
        Ok(None)
    }
}

#[tokio::test]
async fn a_durably_logged_table_leaves_arrow_rows_to_its_log() -> Result<()> {
    let scratch = Scratch::new();
    let mut store = scratch
        .store("t")
        .await
        .with_mutation_adapter(Arc::new(Unreachable));
    assert!(!store.insert_batches(&[existing_rows()]).await?);
    Ok(())
}
