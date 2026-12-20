//! Tells, while a model reply still streams, which tool calls are already complete, so a caller
//! can start safe calls before the provider ends the reply.
//!
//! Arguments are a JSON object, and a JSON object cannot be extended once it parses, so a call is
//! ready as soon as its streamed arguments parse. The provider's own finished call stays the
//! authority: [`ToolCallAssembler::complete`] reports when it differs from what was started early.

use rig::message::ToolCall;
use rig::streaming::ToolCallDeltaContent;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct ReadyCall {
    pub internal_call_id: String,
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Completion {
    /// Not reported before: run it now.
    New(ReadyCall),
    /// Reported early with the same name and arguments: an early result stands.
    Confirmed,
    /// Reported early, but the provider finished it differently: discard any early result and
    /// run this one.
    Revised(ReadyCall),
}

#[derive(Debug, Default)]
struct Partial {
    internal_call_id: String,
    id: String,
    name: String,
    arguments: String,
    reported: Option<(String, Value)>,
}

#[derive(Debug, Default)]
pub struct ToolCallAssembler {
    calls: Vec<Partial>,
}

impl ToolCallAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// A streamed piece of a call. Returns the call when this piece completed it.
    pub fn delta(
        &mut self,
        id: &str,
        internal_call_id: &str,
        content: &ToolCallDeltaContent,
    ) -> Option<ReadyCall> {
        let call = self.entry(internal_call_id);
        if !id.is_empty() {
            call.id = id.to_string();
        }
        match content {
            ToolCallDeltaContent::Name(name) => call.name = name.clone(),
            ToolCallDeltaContent::Delta(chunk) => {
                if call.arguments.trim() == "null" && !chunk.trim().is_empty() {
                    call.arguments.clear();
                }
                call.arguments.push_str(chunk);
            }
        }
        if call.reported.is_some() || call.name.is_empty() {
            return None;
        }
        let arguments = parsed_object(&call.arguments)?;
        call.reported = Some((call.name.clone(), arguments.clone()));
        Some(ReadyCall {
            internal_call_id: call.internal_call_id.clone(),
            id: call.id.clone(),
            name: call.name.clone(),
            arguments,
        })
    }

    /// The provider's finished call.
    pub fn complete(&mut self, internal_call_id: &str, tool_call: &ToolCall) -> Completion {
        let call = self.entry(internal_call_id);
        let ready = ReadyCall {
            internal_call_id: internal_call_id.to_string(),
            id: tool_call.id.clone(),
            name: tool_call.function.name.clone(),
            arguments: tool_call.function.arguments.clone(),
        };
        let reported = call
            .reported
            .replace((ready.name.clone(), ready.arguments.clone()));
        match reported {
            None => Completion::New(ready),
            Some((name, arguments)) if name == ready.name && arguments == ready.arguments => {
                Completion::Confirmed
            }
            Some(_) => Completion::Revised(ready),
        }
    }

    /// Calls reported early that the provider never finished, e.g. after a cut-off stream: their
    /// early results must be discarded.
    pub fn unconfirmed(&self, finished: &[String]) -> Vec<String> {
        self.calls
            .iter()
            .filter(|call| call.reported.is_some() && !finished.contains(&call.internal_call_id))
            .map(|call| call.internal_call_id.clone())
            .collect()
    }

    fn entry(&mut self, internal_call_id: &str) -> &mut Partial {
        let index = match self
            .calls
            .iter()
            .position(|call| call.internal_call_id == internal_call_id)
        {
            Some(index) => index,
            None => {
                self.calls.push(Partial {
                    internal_call_id: internal_call_id.to_string(),
                    ..Partial::default()
                });
                self.calls.len() - 1
            }
        };
        &mut self.calls[index]
    }
}

fn parsed_object(arguments: &str) -> Option<Value> {
    let trimmed = arguments.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return None;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .filter(Value::is_object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig::message::ToolFunction;
    use serde_json::json;

    fn name(value: &str) -> ToolCallDeltaContent {
        ToolCallDeltaContent::Name(value.to_string())
    }

    fn piece(value: &str) -> ToolCallDeltaContent {
        ToolCallDeltaContent::Delta(value.to_string())
    }

    fn finished(name: &str, arguments: Value) -> ToolCall {
        ToolCall {
            id: "call_1".into(),
            call_id: None,
            function: ToolFunction::new(name.into(), arguments),
            signature: None,
            additional_params: None,
        }
    }

    #[test]
    fn a_call_is_ready_when_its_arguments_close() {
        let mut assembler = ToolCallAssembler::new();
        assert_eq!(assembler.delta("call_1", "a", &name("web_search")), None);
        assert_eq!(assembler.delta("call_1", "a", &piece("{\"query\": ")), None);
        assert_eq!(assembler.delta("call_1", "a", &piece("\"rust }\"")), None);
        let ready = assembler
            .delta("call_1", "a", &piece("}"))
            .expect("closed object");
        assert_eq!(ready.name, "web_search");
        assert_eq!(ready.arguments, json!({"query": "rust }"}));
        assert_eq!(assembler.delta("call_1", "a", &piece(" ")), None);
    }

    #[test]
    fn interleaved_calls_complete_independently() {
        let mut assembler = ToolCallAssembler::new();
        assembler.delta("1", "a", &name("read"));
        assembler.delta("2", "b", &name("list"));
        assembler.delta("1", "a", &piece("{\"path\":"));
        let second = assembler
            .delta("2", "b", &piece("{}"))
            .expect("second ready");
        assert_eq!(second.name, "list");
        let first = assembler
            .delta("1", "a", &piece("\"x\"}"))
            .expect("first ready");
        assert_eq!(first.arguments, json!({"path": "x"}));
    }

    #[test]
    fn a_null_placeholder_is_replaced() {
        let mut assembler = ToolCallAssembler::new();
        assembler.delta("1", "a", &name("read"));
        assembler.delta("1", "a", &piece("null"));
        let ready = assembler
            .delta("1", "a", &piece("{\"path\":\"x\"}"))
            .expect("ready");
        assert_eq!(ready.arguments, json!({"path": "x"}));
    }

    #[test]
    fn the_provider_call_confirms_or_revises() {
        let mut assembler = ToolCallAssembler::new();
        assembler.delta("1", "a", &name("read"));
        assembler.delta("1", "a", &piece("{\"path\":\"x\"}"));
        assert_eq!(
            assembler.complete("a", &finished("read", json!({"path": "x"}))),
            Completion::Confirmed
        );

        assembler.delta("2", "b", &name("read"));
        assembler.delta("2", "b", &piece("{}"));
        assert!(matches!(
            assembler.complete("b", &finished("read", json!({"path": "y"}))),
            Completion::Revised(call) if call.arguments == json!({"path": "y"})
        ));

        assert!(matches!(
            assembler.complete("c", &finished("list", json!({}))),
            Completion::New(call) if call.name == "list"
        ));
    }

    #[test]
    fn early_calls_the_provider_never_finished_are_unconfirmed() {
        let mut assembler = ToolCallAssembler::new();
        assembler.delta("1", "a", &name("read"));
        assembler.delta("1", "a", &piece("{}"));
        assembler.delta("2", "b", &name("list"));
        assert_eq!(assembler.unconfirmed(&[]), vec!["a".to_string()]);
        assert!(assembler.unconfirmed(&["a".to_string()]).is_empty());
    }
}
