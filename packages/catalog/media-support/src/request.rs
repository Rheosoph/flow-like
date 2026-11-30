use std::collections::HashMap;

use flow_like_types::{
    Value,
    json::{Map, Serialize, json},
};

/// Inserts `value` unless it is `None` or blank.
pub fn insert_string_if_some(object: &mut Map<String, Value>, key: &str, value: Option<String>) {
    if let Some(value) = value
        && !value.trim().is_empty()
    {
        object.insert(key.to_string(), json!(value));
    }
}

pub fn insert_if_some(object: &mut Map<String, Value>, key: &str, value: Option<impl Serialize>) {
    if let Some(value) = value {
        object.insert(key.to_string(), json!(value));
    }
}

/// Copies the user's extra request options over the generated fields.
pub fn merge_options(object: &mut Map<String, Value>, options: &HashMap<String, Value>) {
    for (key, value) in options {
        object.insert(key.clone(), value.clone());
    }
}

/// A multipart form value: strings as-is, everything else as JSON text.
pub fn form_field_value(value: &Value) -> String {
    value
        .as_str()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| value.to_string())
}
