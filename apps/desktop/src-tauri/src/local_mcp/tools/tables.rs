use super::{Ctx, Effect, Tool, native, tool};
use flow_like::flow::copilot::tool_spec::data_studio_database_tool_spec;
use serde_json::Value;

const UNAVAILABLE_OPERATIONS: &[&str] = &["import_geojson"];
const UNAVAILABLE_PROPERTIES: &[&str] = &["file_name", "geometry_column", "key_column"];

fn schema() -> Value {
    let spec = data_studio_database_tool_spec();
    let mut schema = (spec.schema)();
    if let Some(operations) = schema
        .pointer_mut("/properties/operation/enum")
        .and_then(Value::as_array_mut)
    {
        operations.retain(|operation| {
            operation
                .as_str()
                .is_none_or(|name| !UNAVAILABLE_OPERATIONS.contains(&name))
        });
    }
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        for property in UNAVAILABLE_PROPERTIES {
            properties.remove(*property);
        }
        properties.insert(
            "app_id".into(),
            serde_json::json!({"type": "string", "description": "App id from list_apps."}),
        );
    }
    match schema.get_mut("required").and_then(Value::as_array_mut) {
        Some(required) if !required.iter().any(|name| name == "app_id") => {
            required.insert(0, Value::from("app_id"));
        }
        Some(_) => {}
        None => schema["required"] = serde_json::json!(["app_id"]),
    }
    schema
}

async fn database(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "database_tool", &args).await
}

pub(super) fn tools() -> Vec<Tool> {
    vec![tool(
        "database",
        Effect::ByOperation(data_studio_database_tool_spec()),
        "Manage an app's Data Studio (LanceDB) tables, offline or online: list_tables, describe_table, query (SQL, filter, vector or full-text), insert, update, delete rows, create_table, add_column, drop_columns, alter_column, set_column_metadata, build_index, drop_index and optimize. delete_table permanently destroys a table with all its rows and cannot be undone; it needs confirm_table_name equal to table_name. To remove rows but keep the table, use delete.",
        schema(),
        database,
    )]
}
