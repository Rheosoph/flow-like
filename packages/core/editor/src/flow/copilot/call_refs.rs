//! Results of earlier calls in the same message, named by position. A string argument that reads
//! `$N.path` takes the value at `path` in the JSON result of the message's Nth call, and its call
//! waits for call N. A step that needs an id the same message creates then needs no extra round.
//!
//! Provider call ids are assigned after the model wrote the call, so the model names calls by their
//! position in its message. The path starts with a key, which keeps amounts like `$1.50` literal.

use super::*;
use flow_like_types::tokio::sync::watch;

/// Explains the syntax once, in the system prompt. Static, so it stays part of the cached prefix.
pub(super) const CALL_REFERENCES_PROMPT: &str = "## RESULTS OF EARLIER CALLS\nA tool call may use a value from the result of an earlier call in the same message. Write the whole string argument as `$N.path`: N is the earlier call's position in your message (1 for the first call) and path names a field of its JSON result, with dots between keys and list positions (`$1.event_nodes.0.id`). The call then waits for call N and receives that value instead of the string. If call N's result has no such field, only this call fails. Use it when a later call needs an id or value that an earlier call of the same message creates.";

const MAX_LISTED_KEYS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Reference {
    /// The 1-based position of the call in its message.
    call: usize,
    path: Vec<String>,
}

fn reference(text: &str) -> Option<Reference> {
    let (call, path) = text.strip_prefix('$')?.split_once('.')?;
    if call.is_empty() || call.starts_with('0') || !call.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let path: Vec<String> = path.split('.').map(str::to_string).collect();
    let segment = |part: &String| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    };
    let opens_with_key = path[0]
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_');
    (opens_with_key && path.iter().all(segment)).then_some(Reference {
        call: call.parse().ok()?,
        path,
    })
}

fn collect(value: &Value, found: &mut Vec<Reference>) {
    match value {
        Value::String(text) => found.extend(reference(text)),
        Value::Array(items) => items.iter().for_each(|item| collect(item, found)),
        Value::Object(fields) => fields.values().for_each(|field| collect(field, found)),
        _ => {}
    }
}

fn references(arguments: &Value) -> Vec<Reference> {
    let mut found = Vec::new();
    collect(arguments, &mut found);
    found
}

pub(super) fn has_references(arguments: &Value) -> bool {
    !references(arguments).is_empty()
}

fn unresolved(tool: &str, message: String) -> String {
    json!({
        "status": "error",
        "tool": tool,
        "code": "call_reference_unresolved",
        "retryable": true,
        "message": format!("{message} The call did not run."),
    })
    .to_string()
}

/// The calls of its message that the call at `index` refers to, by index; or the result that
/// answers the call when a reference names no earlier call.
pub(super) fn dependencies(
    tool: &str,
    arguments: &Value,
    index: usize,
) -> std::result::Result<Vec<usize>, String> {
    let mut calls = Vec::new();
    for reference in references(arguments) {
        if reference.call > index {
            let allowed = match index {
                0 => "this is the first call of the message, so it can reference none".to_string(),
                _ => format!("only the calls before this one (1 to {index}) can be referenced"),
            };
            return Err(unresolved(
                tool,
                format!(
                    "`${}.{}` names call {}, but {allowed}.",
                    reference.call,
                    reference.path.join("."),
                    reference.call
                ),
            ));
        }
        if !calls.contains(&(reference.call - 1)) {
            calls.push(reference.call - 1);
        }
    }
    calls.sort_unstable();
    Ok(calls)
}

/// The result of a call the loop plans before any call of its round runs, which therefore cannot
/// wait for another call's result.
pub(super) fn unsupported(tool: &str) -> String {
    unresolved(
        tool,
        format!(
            "`{tool}` cannot take `$N.path` references to other calls of the same message. Call it again in your next message with the values from those results."
        ),
    )
}

fn value_at<'a>(value: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter()
        .try_fold(value, |node, part| match node {
            Value::Object(fields) => fields.get(part),
            Value::Array(items) => items.get(part.parse::<usize>().ok()?),
            _ => None,
        })
        .filter(|found| !found.is_null())
}

fn replace(
    value: &Value,
    lookup: &mut impl FnMut(&Reference) -> std::result::Result<Value, String>,
) -> std::result::Result<Value, String> {
    Ok(match value {
        Value::String(text) => match reference(text) {
            Some(reference) => lookup(&reference)?,
            None => value.clone(),
        },
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| replace(item, lookup))
                .collect::<std::result::Result<_, _>>()?,
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, field)| Ok((key.clone(), replace(field, lookup)?)))
                .collect::<std::result::Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

/// `arguments` with every reference replaced by the value it names in `outputs`, the results of
/// the referenced calls by index.
pub(super) fn resolve(
    tool: &str,
    arguments: &Value,
    outputs: &HashMap<usize, String>,
) -> std::result::Result<Value, String> {
    let mut parsed: HashMap<usize, Option<Value>> = HashMap::new();
    replace(arguments, &mut |reference| {
        let index = reference.call - 1;
        let written = || format!("${}.{}", reference.call, reference.path.join("."));
        let result = parsed
            .entry(index)
            .or_insert_with(|| {
                outputs
                    .get(&index)
                    .and_then(|output| serde_json::from_str::<Value>(output).ok())
            })
            .as_ref()
            .ok_or_else(|| {
                unresolved(
                    tool,
                    format!(
                        "`{}` names call {}, whose result is not JSON.",
                        written(),
                        reference.call
                    ),
                )
            })?;
        value_at(result, &reference.path).cloned().ok_or_else(|| {
            let keys = result
                .as_object()
                .map(|fields| {
                    let listed: Vec<&str> = fields
                        .keys()
                        .take(MAX_LISTED_KEYS)
                        .map(String::as_str)
                        .collect();
                    format!(" Its result has: {}.", listed.join(", "))
                })
                .unwrap_or_default();
            unresolved(
                tool,
                format!(
                    "`{}` names no value in the result of call {}.{keys}",
                    written(),
                    reference.call
                ),
            )
        })
    })
}

/// `arguments` with every reference blank, for the checks that compare targets: a value that is
/// not resolved yet may match anything.
pub(super) fn masked(arguments: &Value) -> Value {
    replace(arguments, &mut |_| Ok(Value::String(String::new())))
        .expect("masking a reference cannot fail")
}

/// What the calls of a round produced, for the calls that refer to them: the output, or `None`
/// when the call did not run (it waits for the owner's answer).
#[derive(Clone)]
pub(super) struct RoundResults {
    referenced: Arc<HashSet<usize>>,
    slots: Arc<watch::Sender<Vec<Option<Option<String>>>>>,
}

impl RoundResults {
    pub(super) fn new(count: usize, referenced: HashSet<usize>) -> Self {
        Self {
            referenced: Arc::new(referenced),
            slots: Arc::new(watch::Sender::new(vec![None; count])),
        }
    }

    pub(super) fn publish(&self, index: usize, output: Option<&str>) {
        if self.referenced.contains(&index) {
            self.slots
                .send_modify(|slots| slots[index] = Some(output.map(str::to_string)));
        }
    }

    /// The outputs of `calls` once all of them finished, or `None` when one of them did not run.
    pub(super) async fn wait(&self, calls: &[usize]) -> Option<HashMap<usize, String>> {
        let mut receiver = self.slots.subscribe();
        let slots = receiver
            .wait_for(|slots| calls.iter().all(|call| slots[*call].is_some()))
            .await
            .ok()?;
        calls
            .iter()
            .map(|call| slots[*call].clone().flatten().map(|output| (*call, output)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_names_a_call_and_a_path_that_starts_with_a_key() {
        assert_eq!(
            reference("$2.event_nodes.0.id"),
            Some(Reference {
                call: 2,
                path: vec!["event_nodes".into(), "0".into(), "id".into()],
            })
        );
        for literal in [
            "$1.50", "$10.99", "$0.id", "$1", "$.id", "1.id", "$1.", "$1.a b", "$x.id",
        ] {
            assert_eq!(reference(literal), None, "{literal}");
        }
    }

    #[test]
    fn dependencies_are_earlier_calls_only() {
        let arguments = json!({"app_id": "$1.app_id", "nested": [{"node": "$2.nodes.0.id"}], "note": "costs $1.50"});
        assert_eq!(dependencies("upsert_event", &arguments, 2), Ok(vec![0, 1]));
        let forward = dependencies("upsert_event", &json!({"id": "$3.id"}), 2).unwrap_err();
        assert!(forward.contains("call_reference_unresolved"));
        assert!(forward.contains("1 to 2"));
        let first = dependencies("upsert_event", &json!({"id": "$1.id"}), 0).unwrap_err();
        assert!(first.contains("the first call of the message"));
    }

    #[test]
    fn references_resolve_to_typed_values_in_place() {
        let outputs = HashMap::from([
            (
                0,
                json!({"status": "ok", "board_id": "b-7", "event_nodes": [{"id": "n-1"}]})
                    .to_string(),
            ),
            (1, json!({"count": 3}).to_string()),
        ]);
        let resolved = resolve(
            "upsert_event",
            &json!({"board_id": "$1.board_id", "node_id": "$1.event_nodes.0.id", "limit": "$2.count", "label": "$1 board"}),
            &outputs,
        )
        .unwrap();
        assert_eq!(
            resolved,
            json!({"board_id": "b-7", "node_id": "n-1", "limit": 3, "label": "$1 board"})
        );
    }

    #[test]
    fn an_unresolvable_reference_explains_itself() {
        let outputs = HashMap::from([
            (
                0,
                json!({"status": "error", "message": "no board", "board_id": null}).to_string(),
            ),
            (1, "plain text".to_string()),
        ]);
        let missing = resolve(
            "upsert_event",
            &json!({"board_id": "$1.board_id"}),
            &outputs,
        )
        .unwrap_err();
        assert!(missing.contains("names no value in the result of call 1"));
        assert!(missing.contains("Its result has: status, message, board_id."));
        assert!(missing.contains("did not run"));
        let text = resolve("upsert_event", &json!({"id": "$2.id"}), &outputs).unwrap_err();
        assert!(text.contains("is not JSON"));
    }

    #[test]
    fn masking_blanks_only_references() {
        assert_eq!(
            masked(&json!({"app_id": "$1.app_id", "board_id": "b", "price": "$1.50"})),
            json!({"app_id": "", "board_id": "b", "price": "$1.50"})
        );
    }

    #[tokio::test]
    async fn a_waiting_call_gets_the_results_it_names_or_learns_one_did_not_run() {
        let results = RoundResults::new(3, HashSet::from([0, 1]));
        let waiting = {
            let results = results.clone();
            tokio::spawn(async move { results.wait(&[0, 1]).await })
        };
        results.publish(2, Some("ignored"));
        results.publish(0, Some("{\"id\":1}"));
        results.publish(1, Some("{\"id\":2}"));
        assert_eq!(
            waiting.await.unwrap(),
            Some(HashMap::from([
                (0, "{\"id\":1}".to_string()),
                (1, "{\"id\":2}".to_string())
            ]))
        );
        let held = RoundResults::new(2, HashSet::from([0]));
        held.publish(0, None);
        assert_eq!(held.wait(&[0]).await, None);
    }
}
