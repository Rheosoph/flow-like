//! Refuses a tool call whose input is not what the tool's schema advertises, before anything
//! runs, early or in its round. Eager input streaming hands the client input the API did not
//! validate. The provider layer replaces an input that is not JSON with `{"INVALID_JSON": raw}`;
//! this answers it, and any input that parses but breaks the schema, with an error result.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use jsonschema::Validator;
use serde_json::{Value, json};

use super::tool_spec::find_global_tool_spec;

const INVALID_JSON_KEY: &str = "INVALID_JSON";

static VALIDATORS: LazyLock<Mutex<HashMap<String, Option<Arc<Validator>>>>> =
    LazyLock::new(Mutex::default);

fn advertised_schema(name: &str) -> Option<Value> {
    flow_like_bot_tools::spec(name)
        .map(|spec| spec.input_schema)
        .or_else(|| find_global_tool_spec(name).map(|spec| (spec.schema)()))
}

fn validator(name: &str) -> Option<Arc<Validator>> {
    let mut validators = VALIDATORS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    validators
        .entry(name.to_owned())
        .or_insert_with(|| {
            let schema = advertised_schema(name)?;
            jsonschema::validator_for(&schema).ok().map(Arc::new)
        })
        .clone()
}

fn error_result(name: &str, code: &str, message: String, raw: Option<&Value>) -> String {
    let mut result = json!({
        "status": "error",
        "tool": name,
        "code": code,
        "retryable": true,
        "message": message,
    });
    if let Some(raw) = raw {
        result[INVALID_JSON_KEY] = raw.clone();
    }
    result.to_string()
}

/// The error result the model receives instead of a run, or `None` when the call may run. A tool
/// with no advertised schema (a dynamic tool) is not checked.
pub(super) fn denial(name: &str, arguments: &Value) -> Option<String> {
    if let Some(raw) = arguments.get(INVALID_JSON_KEY) {
        return Some(error_result(
            name,
            "invalid_json",
            format!(
                "The input of {name} was not valid JSON, so nothing was run. Send the call again as one complete JSON object."
            ),
            Some(raw),
        ));
    }
    mismatch(name, validator(name)?.as_ref(), arguments)
}

fn mismatch(name: &str, validator: &Validator, arguments: &Value) -> Option<String> {
    validator.validate(arguments).err().map(|error| {
        error_result(
            name,
            "invalid_args",
            format!("The arguments of {name} do not match its schema ({error}); nothing was run."),
            None,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_input_that_was_not_json_is_answered_with_the_raw_text() {
        let denied = denial("list_apps", &json!({"INVALID_JSON": "{\"a\": \"b\" c}"})).unwrap();
        let result: Value = serde_json::from_str(&denied).unwrap();
        assert_eq!(result["code"], "invalid_json");
        assert_eq!(result["INVALID_JSON"], "{\"a\": \"b\" c}");
        assert_eq!(result["status"], "error");
    }

    #[test]
    fn arguments_that_break_the_schema_are_refused_and_valid_ones_pass() {
        let tool = "describe_app_interface";
        let denied = denial(tool, &json!({"app_id": "a"})).unwrap();
        assert!(denied.contains("invalid_args"), "{denied}");
        assert!(denial(tool, &json!({"app_id": 7, "event_id": "e"})).is_some());
        assert!(denial(tool, &json!({"app_id": "a", "event_id": "e"})).is_none());
        assert!(denial("a_tool_without_a_schema", &json!({"x": 1})).is_none());
    }

    #[test]
    fn an_undeclared_field_is_refused_only_where_the_schema_forbids_it() {
        let open = jsonschema::validator_for(&json!({
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"]
        }))
        .unwrap();
        let closed = jsonschema::validator_for(&json!({
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"],
            "additionalProperties": false
        }))
        .unwrap();
        let call = json!({"query": "a", "stray": 1});
        assert!(mismatch("search", &open, &call).is_none());
        assert!(mismatch("search", &closed, &call).is_some());
        assert!(mismatch("search", &open, &json!({"stray": 1})).is_some());
        assert!(denial("list_apps", &json!({"query": "a", "stray": 1})).is_none());
    }
}
