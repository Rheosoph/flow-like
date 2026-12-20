use flow_like::flow::{
    execution::{ExecutionEnvironment, context::ExecutionContext},
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_types::{Value, anyhow, async_trait, json};
use serde::Deserialize;

#[crate::register_node]
#[derive(Default)]
pub struct TableRowsAddedEventNode;

impl TableRowsAddedEventNode {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct RowsAdded {
    table: String,
    rows: u64,
    #[serde(default)]
    version: Option<u64>,
}

fn rows_added(payload: Option<&Value>) -> flow_like_types::Result<RowsAdded> {
    let payload = payload
        .filter(|payload| payload.is_object())
        .ok_or_else(|| anyhow!("Rows Added to Table payload must be an object"))?;
    let added: RowsAdded = json::from_value(payload.clone())
        .map_err(|error| anyhow!("Invalid Rows Added to Table payload: {error}"))?;
    if added.table.trim().is_empty() {
        return Err(anyhow!("Rows Added to Table payload names no table"));
    }
    Ok(added)
}

fn outputs(added: RowsAdded) -> [(&'static str, Value); 3] {
    [
        ("table", json::json!(added.table)),
        (
            "rows",
            json::json!(i64::try_from(added.rows).unwrap_or(i64::MAX)),
        ),
        (
            "version",
            json::json!(
                added
                    .version
                    .and_then(|v| i64::try_from(v).ok())
                    .unwrap_or(0)
            ),
        ),
    ]
}

#[async_trait]
impl NodeLogic for TableRowsAddedEventNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "events_table_rows_added",
            "Rows Added to Table Event",
            "Run a server workflow when rows are added to a table of this app, instead of checking the table on a schedule. Rows appended by flows and added in the Data Studio start it; updates, deletes, upserts and direct file writes do not. Rows a run of this Event adds never start it again. While a run is queued or running, further additions start one follow-up run when it ends, and an Event that starts more than 120 runs in an hour pauses until the hour ends. Read the rows you have not handled yet from the table, for example by a status column.",
            "Events",
        );
        node.set_flowscript_name("events", "tableRowsAdded");
        node.add_icon("/flow/icons/event.svg");
        node.set_start(true);
        node.set_version(1);
        node.set_effects(&[]);
        node.add_output_pin(
            "exec_out",
            "Output",
            "Run when rows were added to the table",
            VariableType::Execution,
        );
        node.add_output_pin(
            "table",
            "Table",
            "Name of the table the rows were added to",
            VariableType::String,
        );
        node.add_output_pin(
            "rows",
            "Rows",
            "How many rows were added. For a follow-up run, the rows added while the previous run ran (best effort)",
            VariableType::Integer,
        );
        node.add_output_pin(
            "version",
            "Version",
            "Table version that contains the added rows, or 0 when unknown",
            VariableType::Integer,
        );
        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        if context.execution_environment() != ExecutionEnvironment::Server {
            return Err(anyhow!("Rows Added to Table Events only run on the server"));
        }
        let added = rows_added(context.get_payload().await?.payload.as_ref())?;
        for (name, value) in outputs(added) {
            context.set_pin_value(name, value).await?;
        }
        let exec_out = context.get_pin_by_name("exec_out").await?;
        context.activate_exec_pin_ref(&exec_out).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like::flow::pin::PinType;
    use flow_like_types::json::json;

    #[test]
    fn the_payload_lands_on_typed_pins() {
        let added =
            rows_added(Some(&json!({"table": "outbox", "rows": 3, "version": 17}))).unwrap();
        let values: std::collections::HashMap<_, _> = outputs(added).into_iter().collect();
        assert_eq!(values["table"], json!("outbox"));
        assert_eq!(values["rows"], json!(3));
        assert_eq!(values["version"], json!(17));

        let unversioned = rows_added(Some(
            &json!({"table": "outbox", "rows": 1, "version": null}),
        ))
        .unwrap();
        assert_eq!(outputs(unversioned)[2].1, json!(0));
    }

    #[test]
    fn a_malformed_payload_is_rejected() {
        assert!(rows_added(None).is_err());
        for payload in [
            json!("outbox"),
            json!({}),
            json!({"table": "", "rows": 1}),
            json!({"table": "outbox"}),
            json!({"table": "outbox", "rows": -1}),
        ] {
            assert!(rows_added(Some(&payload)).is_err(), "{payload}");
        }
    }

    #[test]
    fn the_node_is_a_server_start_node_with_one_pin_per_field() {
        let node = TableRowsAddedEventNode.get_node();
        assert_eq!(node.start, Some(true));
        assert_eq!(node.version, Some(1));
        assert_eq!(node.effects.as_ref().map(Vec::len), Some(0));
        let mut pins: Vec<_> = node
            .pins
            .values()
            .map(|pin| {
                (
                    pin.name.as_str(),
                    pin.data_type.clone(),
                    pin.pin_type.clone(),
                )
            })
            .collect();
        pins.sort_by(|a, b| a.0.cmp(b.0));
        assert_eq!(
            pins,
            [
                ("exec_out", VariableType::Execution, PinType::Output),
                ("rows", VariableType::Integer, PinType::Output),
                ("table", VariableType::String, PinType::Output),
                ("version", VariableType::Integer, PinType::Output),
            ]
        );
    }
}
