use std::sync::LazyLock;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    None,
    Ask,
}

/// What core registers for a tool: the model-facing description, the JSON Schema of its
/// arguments and the gates.
#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    /// The capability that switches the tool on; `None` for tools every bot with a workspace has.
    pub capability: Option<&'static str>,
    pub module: &'static str,
    pub approval: Approval,
    /// Arguments that make a single call ask for approval when set (dotted paths).
    pub approval_args: &'static [&'static str],
    pub mutating: bool,
    pub input_schema: Value,
}

const ANY_JSON_TYPES: [&str; 6] = ["object", "array", "string", "number", "boolean", "null"];
const ANY_JSON_ARRAY_DEPTH: usize = 3;
const ANY_JSON_DESCRIPTION: &str =
    "Any JSON value: object, array, string, number, boolean or null.";

/// Typed stand-in for an arbitrary JSON tool argument. schemars renders `serde_json::Value` as a
/// typeless schema, which OpenAI's strict tool schemas reject and rig's Gemini conversion turns
/// into `"type": ""`. Array nesting is unrolled to a fixed depth to avoid recursive `$ref`s.
pub(crate) fn any_json_value_schema(_: &mut SchemaGenerator) -> Schema {
    let mut items = json!({ "type": ["object", "string", "number", "boolean", "null"] });
    for _ in 1..ANY_JSON_ARRAY_DEPTH {
        items = json!({ "type": ANY_JSON_TYPES, "items": items });
    }
    json_schema!({
        "type": ANY_JSON_TYPES,
        "description": ANY_JSON_DESCRIPTION,
        "items": items
    })
}

/// Typed stand-in for an optional JSON object argument.
pub(crate) fn optional_object_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({
        "type": ["object", "null"]
    })
}

fn json_type_for_const(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                "integer"
            } else {
                "number"
            }
        }
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn rewrite_const_to_enum(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if let Some(const_value) = object.remove("const") {
                let inferred_type = json_type_for_const(&const_value);
                object
                    .entry("enum")
                    .or_insert_with(|| Value::Array(vec![const_value]));
                object
                    .entry("type")
                    .or_insert_with(|| Value::String(inferred_type.to_string()));
            }
            for child in object.values_mut() {
                rewrite_const_to_enum(child);
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                rewrite_const_to_enum(item);
            }
        }
        _ => {}
    }
}

pub fn schema_of<T: JsonSchema>() -> Value {
    let mut schema = serde_json::to_value(schemars::schema_for!(T)).unwrap_or(Value::Null);
    rewrite_const_to_enum(&mut schema);
    if let Some(object) = schema.as_object_mut() {
        object.remove("$schema");
        object.remove("title");
        if object.get("type").is_some_and(|kind| kind == "object") {
            object
                .entry("properties")
                .or_insert_with(|| Value::Object(Default::default()));
        }
    }
    schema
}

/// Every tool's spec, built once. Generating all argument schemas again for each lookup made a
/// bot's tool list cost one full pass per tool.
static SPECS: LazyLock<Vec<ToolSpec>> = LazyLock::new(build_specs);

pub fn specs() -> Vec<ToolSpec> {
    SPECS.clone()
}

fn build_specs() -> Vec<ToolSpec> {
    let mut all = crate::files::specs();
    all.extend(crate::configuration::specs());
    all.extend(crate::crew::specs());
    all.extend(crate::knowledge::specs());
    all.extend(crate::documents::specs());
    all.extend(crate::code::specs());
    all.extend(crate::image::specs());
    all.extend(crate::barcode::specs());
    all.extend(crate::email::specs());
    all.extend(crate::notify::specs());
    all.extend(crate::people::specs());
    all.extend(crate::rooms::specs());
    all.extend(crate::user_context::specs());
    all.extend(crate::schedule::specs());
    all.extend(crate::places::specs());
    all.extend(crate::calendar::specs());
    all.extend(crate::skills::specs());
    all.extend(crate::browser::specs());
    all.extend(crate::computer::specs());
    all.extend(crate::shell::specs());
    all.extend(crate::secrets::specs());
    all.extend(crate::services::specs());
    all.extend(crate::web::specs());
    #[cfg(feature = "data")]
    all.extend(crate::data::specs());
    all
}

pub fn spec(name: &str) -> Option<ToolSpec> {
    SPECS.iter().find(|spec| spec.name == name).cloned()
}
