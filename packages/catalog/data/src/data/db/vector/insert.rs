#[cfg(feature = "execute")]
use flow_like::flow::cell::Cell;
#[cfg(feature = "execute")]
use flow_like::flow::execution::LogLevel;
use flow_like::flow::{
    execution::context::ExecutionContext,
    node::{Node, NodeLogic},
    pin::{PinOptions, ValueType},
    variable::VariableType,
};
#[cfg(feature = "execute")]
use flow_like_storage::object_store::ObjectStoreExt;
#[cfg(feature = "execute")]
use flow_like_storage::object_store::buffered::BufReader;
#[cfg(feature = "execute")]
use flow_like_storage::{arrow_array::RecordBatch, databases::vector::buffered::RenderRows};
#[cfg(feature = "execute")]
use flow_like_types::Value;
use flow_like_types::{async_trait, json::json};
#[cfg(feature = "execute")]
use futures::StreamExt;
#[cfg(feature = "execute")]
use std::sync::Arc;

use crate::data::path::FlowPath;

use super::NodeDBConnection;

#[crate::register_node]
#[derive(Default)]
pub struct InsertLocalDatabaseNode {}

impl InsertLocalDatabaseNode {
    pub fn new() -> Self {
        InsertLocalDatabaseNode {}
    }
}

#[async_trait]
impl NodeLogic for InsertLocalDatabaseNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "insert_local_db",
            "Insert",
            "Faster than Upsert, but might write duplicate items.",
            "Data/Database/Insert",
        );
        node.set_flowscript_name("db", "insertOne");
        node.set_receiver("database");
        node.add_icon("/flow/icons/database.svg");

        node.add_input_pin("exec_in", "Input", "", VariableType::Execution);
        node.add_input_pin(
            "database",
            "Database",
            "Database Connection Reference",
            VariableType::Struct,
        )
        .set_schema::<NodeDBConnection>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin("value", "Value", "Value to Insert", VariableType::Struct)
            .set_open_schema();

        node.add_output_pin(
            "exec_out",
            "Success",
            "Insert succeeded",
            VariableType::Execution,
        );
        node.add_output_pin("error", "Error", "Insert failed", VariableType::Execution);
        node.add_output_pin(
            "error_message",
            "Error Message",
            "Error details",
            VariableType::String,
        );

        super::add_write_receipt_outputs(&mut node);
        node.set_version(3);
        node
    }

    #[cfg(feature = "execute")]
    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        super::publish_write_receipt(context, None, "").await?;
        context.deactivate_exec_pin("error").await?;

        let database: NodeDBConnection = context.evaluate_pin("database").await?;
        let database = database.load(context).await?;
        let value: Value = context.evaluate_pin("value").await?;
        let value = vec![value];

        match database.insert_from_with_receipt(context, value).await {
            Ok(receipt) => {
                let fallback = if database.has_buffered_writes().await {
                    "buffered"
                } else {
                    "applied"
                };
                super::publish_write_receipt(context, receipt, fallback).await?;
                context.activate_exec_pin("exec_out").await?;
            }
            Err(e) => {
                context.log_message(&format!("Database insert failed: {e:#}"), LogLevel::Error);
                context
                    .set_pin_value("error_message", json!(e.to_string()))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }

    #[cfg(not(feature = "execute"))]
    async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        Err(flow_like_types::anyhow!(
            "Node execution is not enabled. Rebuild with the execute feature flag."
        ))
    }
}

#[crate::register_node]
#[derive(Default)]
pub struct BatchInsertLocalDatabaseNode {}

impl BatchInsertLocalDatabaseNode {
    pub fn new() -> Self {
        BatchInsertLocalDatabaseNode {}
    }
}

#[async_trait]
impl NodeLogic for BatchInsertLocalDatabaseNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "batch_insert_local_db",
            "Batch Insert",
            "Inserts multiple items at once. Faster than Upsert but might produce duplicates.",
            "Data/Database/Insert",
        );
        node.set_flowscript_name("db", "batchInsert");
        node.set_receiver("database");
        node.add_icon("/flow/icons/database.svg");

        node.add_input_pin("exec_in", "Input", "", VariableType::Execution);
        node.add_input_pin(
            "database",
            "Database",
            "Database Connection Reference",
            VariableType::Struct,
        )
        .set_schema::<NodeDBConnection>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin("value", "Value", "Value to Insert", VariableType::Struct)
            .set_value_type(ValueType::Array)
            .set_open_schema();

        node.add_output_pin(
            "exec_out",
            "Success",
            "Insert succeeded",
            VariableType::Execution,
        );
        node.add_output_pin("error", "Error", "Insert failed", VariableType::Execution);
        node.add_output_pin(
            "error_message",
            "Error Message",
            "Error details",
            VariableType::String,
        );

        super::add_write_receipt_outputs(&mut node);
        node.set_version(3);
        node
    }

    #[cfg(feature = "execute")]
    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        super::publish_write_receipt(context, None, "").await?;
        context.deactivate_exec_pin("error").await?;

        let database: NodeDBConnection = context.evaluate_pin("database").await?;
        let database = database.load(context).await?;
        let inserted = match table_rows(context).await {
            Some((batches, rows)) => {
                database
                    .insert_batches_from_with_receipt(context, batches, rows)
                    .await
            }
            None => {
                let value: Vec<Value> = context.evaluate_pin("value").await?;
                database.insert_from_with_receipt(context, value).await
            }
        };

        match inserted {
            Ok(receipt) => {
                let fallback = if database.has_buffered_writes().await {
                    "buffered"
                } else {
                    "applied"
                };
                super::publish_write_receipt(context, receipt, fallback).await?;
                context.activate_exec_pin("exec_out").await?;
            }
            Err(e) => {
                context.log_message(
                    &format!("Database batch insert failed: {e:#}"),
                    LogLevel::Error,
                );
                context
                    .set_pin_value("error_message", json!(e.to_string()))
                    .await?;
                context.activate_exec_pin("error").await?;
            }
        }

        Ok(())
    }

    #[cfg(not(feature = "execute"))]
    async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        Err(flow_like_types::anyhow!(
            "Node execution is not enabled. Rebuild with the execute feature flag."
        ))
    }
}

/// The batches of a `value` that holds a Lance read's or a SQL query's rows, with its JSON rows
/// for where the table takes those instead.
#[cfg(feature = "execute")]
async fn table_rows(context: &ExecutionContext) -> Option<(Vec<RecordBatch>, RenderRows)> {
    let Ok(Cell::Table(table)) = context.evaluate_cell("value").await else {
        return None;
    };
    let batches = super::rows::row_batches(table.as_ref())?;
    let rows: RenderRows = Arc::new(move || match table.to_json() {
        Value::Array(rows) => Ok(rows),
        _ => Err(flow_like_types::anyhow!(
            "Rendering the rows to insert as JSON failed; the log holds the rendering error"
        )),
    });
    Some((batches, rows))
}

#[crate::register_node]
#[derive(Default)]
pub struct BatchInsertCSVLocalDatabaseNode {}

impl BatchInsertCSVLocalDatabaseNode {
    pub fn new() -> Self {
        BatchInsertCSVLocalDatabaseNode {}
    }
}

#[async_trait]
impl NodeLogic for BatchInsertCSVLocalDatabaseNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "csv_insert_local_db",
            "Batch Insert (CSV)",
            "Inserts multiple items at once. Faster than Upsert but might produce duplicates.",
            "Data/Database/Insert",
        );
        node.set_flowscript_name("db", "insertCsv");
        node.set_receiver("database");
        node.add_icon("/flow/icons/database.svg");

        node.add_input_pin("exec_in", "Input", "", VariableType::Execution);
        node.add_input_pin(
            "database",
            "Database",
            "Database Connection Reference",
            VariableType::Struct,
        )
        .set_schema::<NodeDBConnection>()
        .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin("csv", "CSV", "CSV Path", VariableType::Struct)
            .set_schema::<FlowPath>()
            .set_options(PinOptions::new().set_enforce_schema(true).build());

        node.add_input_pin(
            "chunk_size",
            "Chunk Size",
            "Chunk Size for Buffered Read",
            VariableType::Integer,
        )
        .set_default_value(Some(json!(10_000)));

        node.add_input_pin(
            "delimiter",
            "Delimiter",
            "Delimiter for CSV",
            VariableType::String,
        )
        .set_default_value(Some(json!(",")));

        node.add_output_pin(
            "exec_out",
            "Success",
            "Insert succeeded",
            VariableType::Execution,
        );
        node.add_output_pin("error", "Error", "Insert failed", VariableType::Execution);
        node.add_output_pin(
            "error_message",
            "Error Message",
            "Error details",
            VariableType::String,
        );

        super::add_write_receipt_outputs(&mut node);
        node.set_version(3);
        node
    }

    #[cfg(feature = "execute")]
    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        super::publish_write_receipt(context, None, "").await?;
        context.deactivate_exec_pin("error").await?;
        let database: NodeDBConnection = context.evaluate_pin("database").await?;
        let database = database.load(context).await?;
        let delimiter: String = context.evaluate_pin("delimiter").await?;
        let delimiter = *delimiter
            .as_bytes()
            .first()
            .ok_or_else(|| flow_like_types::anyhow!("CSV insert requires a non-empty delimiter"))?;
        let csv_path: FlowPath = context.evaluate_pin("csv").await?;
        let store = csv_path.to_runtime(context).await?;
        let location = store.path.clone();
        let get_request = store.store.as_generic().get(&location).await?;
        let reader = BufReader::new(store.store.as_generic(), &get_request.meta);

        let mut rdr = csv_async::AsyncReaderBuilder::new()
            .has_headers(true)
            .buffer_capacity(32 * 1024 * 1024)
            .delimiter(delimiter)
            .create_reader(reader);

        let chunk_size: u64 = context.evaluate_pin("chunk_size").await?;
        let headers = rdr.byte_headers().await?.clone();
        let headers = headers
            .iter()
            .map(|h| {
                let lossy_header = String::from_utf8_lossy(h);
                lossy_header.to_string()
            })
            .collect::<Vec<String>>();

        let mut records = rdr.byte_records();
        let mut chunk = Vec::with_capacity(chunk_size as usize);

        let mut errors: Vec<String> = Vec::new();
        let mut last_receipt = None;

        while let Some(element) = records.next().await {
            let record = match element {
                Ok(record) => record,
                Err(e) => {
                    let message = format!("Error reading CSV record: {e:#}");
                    context.log_message(&message, LogLevel::Error);
                    errors.push(message);
                    continue;
                }
            };
            let json_obj =
                headers
                    .iter()
                    .zip(record.iter())
                    .fold(json!({}), |mut acc, (header, value)| {
                        let lossy_value = String::from_utf8_lossy(value);
                        acc[header] = json!(lossy_value.to_string());
                        acc
                    });
            chunk.push(json_obj);
            if chunk.len() as u64 == chunk_size {
                let full = std::mem::replace(&mut chunk, Vec::with_capacity(chunk_size as usize));
                let insert = database.insert_from_with_receipt(context, full).await;
                if let Ok(receipt) = &insert {
                    last_receipt = receipt.clone();
                }
                if let Err(e) = insert {
                    context
                        .log_message(&format!("Error inserting chunk: {:?}", e), LogLevel::Error);
                    errors.push(e.to_string());
                }
            }
        }

        if !chunk.is_empty() {
            let insert = database
                .insert_from_with_receipt(context, std::mem::take(&mut chunk))
                .await;
            if let Ok(receipt) = &insert {
                last_receipt = receipt.clone();
            }
            if let Err(e) = insert {
                context.log_message(&format!("Error inserting chunk: {:?}", e), LogLevel::Error);
                errors.push(e.to_string());
            }
        }

        if errors.is_empty() {
            let fallback = if database.has_buffered_writes().await {
                "buffered"
            } else {
                "applied"
            };
            super::publish_write_receipt(context, last_receipt, fallback).await?;
            context.activate_exec_pin("exec_out").await?;
        } else {
            context
                .set_pin_value("error_message", json!(errors.join("; ")))
                .await?;
            context.activate_exec_pin("error").await?;
        }

        Ok(())
    }

    #[cfg(not(feature = "execute"))]
    async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        Err(flow_like_types::anyhow!(
            "Data processing requires the 'execute' feature"
        ))
    }
}
