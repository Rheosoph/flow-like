//! One streamed model round. Chunks reach the stream handler through a bounded channel, so the
//! `on_stream` subgraph never holds up the provider stream, and every chunk is delivered before
//! the round ends. Read-only MCP calls start as soon as the stream completes them.

use super::{
    StreamHandler, flatten_reasoning,
    mcp::{EarlyCalls, McpRoute},
    tool_calls::parse_object_arguments,
};
use flow_like::flow::execution::context::ExecutionContext;
use flow_like_model_provider::{
    llm::DynamicStreamingResponse,
    response::{CallTiming, Response},
    response_chunk::ResponseChunk,
    tool_call_assembler::{Completion, ReadyCall, ToolCallAssembler},
};
use flow_like_types::{Value, anyhow, sync::mpsc};
use futures::StreamExt;
use rig::completion::Usage as RigUsage;
use rig::message::{AssistantContent, ToolCall as RigToolCall, ToolFunction};
use rig::streaming::{StreamedAssistantContent, StreamingCompletionResponse, ToolCallDeltaContent};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

const CHUNK_BUFFER: usize = 256;

/// When a tool call of the round was complete.
pub struct RoundCall {
    pub known_at: Instant,
    pub internal_call_id: String,
}

/// A call the stream completed, or one it finished differently than reported.
#[derive(Debug, PartialEq)]
pub enum RoundEvent {
    /// `usize` is the call's place in the round, by first appearance.
    Ready(usize, ReadyCall),
    Revised(String),
}

pub struct StreamedRound {
    pub contents: Vec<AssistantContent>,
    /// One entry per tool call in `contents`, in the same order.
    pub calls: Vec<RoundCall>,
    pub usage: Option<RigUsage>,
    pub response: Response,
    pub timing: CallTiming,
}

/// Streams one model reply: `sent_at` is when the request was sent. Calls to `early_routes`
/// start in `early` while the reply still streams.
pub async fn stream_round(
    context: &mut ExecutionContext,
    stream_state: &dyn StreamHandler,
    stream: StreamingCompletionResponse<DynamicStreamingResponse>,
    model: &str,
    sent_at: Instant,
    early: &mut EarlyCalls,
    early_routes: &HashMap<String, McpRoute>,
) -> flow_like_types::Result<StreamedRound> {
    let (sender, receiver) = mpsc::channel(CHUNK_BUFFER);
    let (round, delivered) = futures::join!(
        read_stream(stream, sender, model, sent_at, early, early_routes),
        deliver_chunks(context, stream_state, receiver)
    );
    delivered?;
    round
}

async fn deliver_chunks(
    context: &mut ExecutionContext,
    stream_state: &dyn StreamHandler,
    mut receiver: mpsc::Receiver<ResponseChunk>,
) -> flow_like_types::Result<()> {
    while let Some(chunk) = receiver.recv().await {
        stream_state.emit_chunk(context, &chunk).await?;
    }
    Ok(())
}

async fn read_stream(
    mut stream: StreamingCompletionResponse<DynamicStreamingResponse>,
    sender: mpsc::Sender<ResponseChunk>,
    model: &str,
    sent_at: Instant,
    early: &mut EarlyCalls,
    early_routes: &HashMap<String, McpRoute>,
) -> flow_like_types::Result<StreamedRound> {
    let mut reader = RoundReader::new(model, sent_at);
    loop {
        let item = if early.is_running() {
            tokio::select! {
                item = stream.next() => item,
                () = early.settle_one() => continue,
            }
        } else {
            stream.next().await
        };
        let Some(item) = item else {
            break;
        };
        let item = item.map_err(|error| anyhow!("Streaming error: {}", error))?;
        let chunk = reader.apply(item, Instant::now());
        for event in reader.take_events() {
            early.apply(event, early_routes);
        }
        if let Some(chunk) = chunk
            && sender.send(chunk).await.is_err()
        {
            return Err(anyhow!("The stream handler stopped taking chunks"));
        }
    }
    let (round, finish) = reader.finish(Instant::now());
    if sender.send(finish).await.is_err() {
        return Err(anyhow!("The stream handler stopped taking chunks"));
    }
    Ok(round)
}

struct DeltaCall {
    internal_call_id: String,
    id: String,
    name: String,
    arguments: String,
    ready_at: Option<Instant>,
}

/// Folds stream items into the round. Calls that arrive only as deltas keep the order in which
/// they first appeared.
pub struct RoundReader {
    model: String,
    sent_at: Instant,
    first_item: Option<Instant>,
    first_tool_call: Option<Instant>,
    contents: Vec<AssistantContent>,
    calls: Vec<RoundCall>,
    finished_ids: HashSet<String>,
    deltas: Vec<DeltaCall>,
    assembler: ToolCallAssembler,
    /// Internal call ids by first appearance.
    ordinals: Vec<String>,
    events: Vec<RoundEvent>,
    reasoning: String,
    usage: Option<RigUsage>,
    finish_reason: Option<String>,
    response: Response,
}

impl RoundReader {
    pub fn new(model: &str, sent_at: Instant) -> Self {
        let mut response = Response::new();
        response.model = Some(model.to_string());
        Self {
            model: model.to_string(),
            sent_at,
            first_item: None,
            first_tool_call: None,
            contents: Vec::new(),
            calls: Vec::new(),
            finished_ids: HashSet::new(),
            deltas: Vec::new(),
            assembler: ToolCallAssembler::new(),
            ordinals: Vec::new(),
            events: Vec::new(),
            reasoning: String::new(),
            usage: None,
            finish_reason: None,
            response,
        }
    }

    /// Calls completed or revised by the items applied since the last take.
    pub fn take_events(&mut self) -> Vec<RoundEvent> {
        std::mem::take(&mut self.events)
    }

    fn ordinal(&mut self, internal_call_id: &str) -> usize {
        match self.ordinals.iter().position(|id| id == internal_call_id) {
            Some(ordinal) => ordinal,
            None => {
                self.ordinals.push(internal_call_id.to_string());
                self.ordinals.len() - 1
            }
        }
    }

    /// Takes one stream item and returns the chunk to emit for it, if any.
    pub fn apply(
        &mut self,
        item: StreamedAssistantContent<DynamicStreamingResponse>,
        now: Instant,
    ) -> Option<ResponseChunk> {
        self.first_item.get_or_insert(now);
        let chunk = match item {
            StreamedAssistantContent::Text(text) => {
                let chunk = ResponseChunk::from_text(&text.text, &self.model);
                // Deltas are token fragments: one growing text item, not one item per token.
                if let Some(AssistantContent::Text(last)) = self.contents.last_mut() {
                    last.text.push_str(&text.text);
                } else {
                    self.contents.push(AssistantContent::Text(text));
                }
                Some(chunk)
            }
            StreamedAssistantContent::ToolCall {
                tool_call,
                internal_call_id,
            } => {
                let chunk = ResponseChunk::from_tool_call(&tool_call, &self.model);
                self.first_tool_call.get_or_insert(now);
                let ordinal = self.ordinal(&internal_call_id);
                match self.assembler.complete(&internal_call_id, &tool_call) {
                    Completion::New(ready) => self.events.push(RoundEvent::Ready(ordinal, ready)),
                    Completion::Confirmed => {}
                    Completion::Revised(_) => self
                        .events
                        .push(RoundEvent::Revised(internal_call_id.clone())),
                }
                let known_at = self
                    .deltas
                    .iter()
                    .find(|call| call.internal_call_id == internal_call_id)
                    .and_then(|call| call.ready_at)
                    .unwrap_or(now);
                self.finished_ids.insert(internal_call_id.clone());
                if !tool_call.id.is_empty() {
                    self.finished_ids.insert(tool_call.id.clone());
                }
                self.contents.push(AssistantContent::ToolCall(tool_call));
                self.calls.push(RoundCall {
                    known_at,
                    internal_call_id,
                });
                Some(chunk)
            }
            StreamedAssistantContent::ToolCallDelta {
                id,
                internal_call_id,
                content,
            } => {
                let ordinal = self.ordinal(&internal_call_id);
                let ready = match self.assembler.delta(&id, &internal_call_id, &content) {
                    Some(call) => {
                        self.first_tool_call.get_or_insert(now);
                        self.events.push(RoundEvent::Ready(ordinal, call));
                        true
                    }
                    None => false,
                };
                let index = match self
                    .deltas
                    .iter()
                    .position(|call| call.internal_call_id == internal_call_id)
                {
                    Some(index) => index,
                    None => {
                        self.deltas.push(DeltaCall {
                            internal_call_id: internal_call_id.clone(),
                            id: String::new(),
                            name: String::new(),
                            arguments: String::new(),
                            ready_at: None,
                        });
                        self.deltas.len() - 1
                    }
                };
                let call = &mut self.deltas[index];
                if call.id.is_empty() && !id.is_empty() {
                    call.id = id.clone();
                }
                let chunk = match &content {
                    ToolCallDeltaContent::Name(name) => {
                        call.name.push_str(name);
                        ResponseChunk::from_tool_call_name_delta(&id, name, &self.model)
                    }
                    ToolCallDeltaContent::Delta(delta) => {
                        call.arguments.push_str(delta);
                        ResponseChunk::from_tool_call_delta(&id, delta, &self.model)
                    }
                };
                if ready {
                    call.ready_at.get_or_insert(now);
                }
                Some(chunk)
            }
            StreamedAssistantContent::Reasoning(reasoning) => {
                // Some providers stream reasoning deltas and then replay the whole block as one
                // final item, others send one item per chunk: emit only what is new.
                let text = flatten_reasoning(&reasoning);
                let new_text = if let Some(suffix) = text.strip_prefix(self.reasoning.as_str()) {
                    suffix
                } else if self.reasoning.ends_with(text.as_str()) {
                    ""
                } else {
                    text.as_str()
                };
                if new_text.is_empty() {
                    None
                } else {
                    self.reasoning.push_str(new_text);
                    Some(ResponseChunk::from_reasoning(new_text, &self.model))
                }
            }
            StreamedAssistantContent::ReasoningDelta { reasoning, .. } => {
                self.reasoning.push_str(&reasoning);
                Some(ResponseChunk::from_reasoning(&reasoning, &self.model))
            }
            StreamedAssistantContent::Final(response) => {
                self.usage = response.usage;
                self.finish_reason = response.finish_reason;
                None
            }
        };
        if let Some(chunk) = &chunk {
            self.response.push_chunk(chunk.clone());
        }
        chunk
    }

    /// Ends the round at `now`. Calls that only arrived as deltas follow the finished calls;
    /// their argument text stays text when it is not a JSON object, for the caller to reject.
    pub fn finish(mut self, now: Instant) -> (StreamedRound, ResponseChunk) {
        let finish = ResponseChunk::finish(
            &self.model,
            self.usage.as_ref(),
            self.finish_reason.as_deref(),
        );
        self.response.push_chunk(finish.clone());
        for call in std::mem::take(&mut self.deltas) {
            if call.name.is_empty()
                || self.finished_ids.contains(&call.internal_call_id)
                || (!call.id.is_empty() && self.finished_ids.contains(&call.id))
            {
                continue;
            }
            let internal_call_id = call.internal_call_id.clone();
            let id = if call.id.is_empty() {
                call.internal_call_id
            } else {
                call.id
            };
            let arguments = parse_object_arguments(&call.arguments)
                .unwrap_or_else(|_| Value::String(call.arguments));
            self.contents.push(AssistantContent::ToolCall(RigToolCall {
                id: id.clone(),
                call_id: Some(id),
                function: ToolFunction {
                    name: call.name,
                    arguments,
                },
                signature: None,
                additional_params: None,
            }));
            self.calls.push(RoundCall {
                known_at: call.ready_at.unwrap_or(now),
                internal_call_id,
            });
        }
        let since_sent =
            |at: Instant| at.saturating_duration_since(self.sent_at).as_millis() as u64;
        let timing = CallTiming {
            duration_ms: since_sent(now),
            ttft_ms: self.first_item.map(since_sent),
            first_tool_call_ms: self.first_tool_call.map(since_sent),
        };
        (
            StreamedRound {
                contents: self.contents,
                calls: self.calls,
                usage: self.usage,
                response: self.response,
                timing,
            },
            finish,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn delta(
        internal: &str,
        content: ToolCallDeltaContent,
    ) -> StreamedAssistantContent<DynamicStreamingResponse> {
        StreamedAssistantContent::ToolCallDelta {
            id: format!("call_{internal}"),
            internal_call_id: internal.to_string(),
            content,
        }
    }

    fn name(value: &str) -> ToolCallDeltaContent {
        ToolCallDeltaContent::Name(value.to_string())
    }

    fn piece(value: &str) -> ToolCallDeltaContent {
        ToolCallDeltaContent::Delta(value.to_string())
    }

    fn calls(round: &StreamedRound) -> Vec<(String, Value)> {
        round
            .contents
            .iter()
            .filter_map(|content| match content {
                AssistantContent::ToolCall(call) => {
                    Some((call.function.name.clone(), call.function.arguments.clone()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn delta_calls_keep_their_first_seen_order_and_broken_arguments_stay_text() {
        let sent = Instant::now();
        let at = |ms| sent + Duration::from_millis(ms);
        let mut reader = RoundReader::new("model", sent);
        for (ms, item) in [
            (5, delta("z", name("zeta"))),
            (6, delta("a", name("alpha"))),
            (7, delta("m", name("mu"))),
            (8, delta("z", piece("{\"q\": 1}"))),
            (9, delta("a", piece("{\"q\": "))),
            (10, delta("m", piece(""))),
        ] {
            reader.apply(item, at(ms));
        }
        let (round, _) = reader.finish(at(20));

        assert_eq!(
            calls(&round),
            vec![
                ("zeta".to_string(), flow_like_types::json::json!({"q": 1})),
                ("alpha".to_string(), Value::String("{\"q\": ".to_string())),
                ("mu".to_string(), flow_like_types::json::json!({})),
            ]
        );
        let known: Vec<_> = round.calls.iter().map(|call| call.known_at).collect();
        assert_eq!(known, vec![at(8), at(20), at(20)]);
        assert_eq!(round.timing.ttft_ms, Some(5));
        assert_eq!(round.timing.first_tool_call_ms, Some(8));
        assert_eq!(round.timing.duration_ms, 20);
    }

    #[test]
    fn finished_calls_are_not_repeated_from_their_deltas() {
        let sent = Instant::now();
        let mut reader = RoundReader::new("model", sent);
        reader.apply(delta("a", name("alpha")), sent);
        reader.apply(delta("a", piece("{}")), sent);
        reader.apply(
            StreamedAssistantContent::ToolCall {
                tool_call: RigToolCall {
                    id: "call_a".into(),
                    call_id: None,
                    function: ToolFunction {
                        name: "alpha".into(),
                        arguments: flow_like_types::json::json!({}),
                    },
                    signature: None,
                    additional_params: None,
                },
                internal_call_id: "a".into(),
            },
            sent,
        );
        reader.apply(StreamedAssistantContent::text("done"), sent);
        let (round, _) = reader.finish(sent);
        assert_eq!(calls(&round).len(), 1);
        assert_eq!(round.calls.len(), 1);
    }

    fn finished(
        internal: &str,
        name: &str,
        arguments: Value,
    ) -> StreamedAssistantContent<DynamicStreamingResponse> {
        StreamedAssistantContent::ToolCall {
            tool_call: RigToolCall {
                id: format!("call_{internal}"),
                call_id: None,
                function: ToolFunction {
                    name: name.into(),
                    arguments,
                },
                signature: None,
                additional_params: None,
            },
            internal_call_id: internal.into(),
        }
    }

    #[test]
    fn calls_are_reported_once_when_complete_with_their_place_in_the_round() {
        let sent = Instant::now();
        let mut reader = RoundReader::new("model", sent);
        let mut events = Vec::new();
        for item in [
            delta("a", name("alpha")),
            delta("a", piece("{\"q\":")),
            delta("a", piece(" 1}")),
            finished("a", "alpha", flow_like_types::json::json!({"q": 1})),
            delta("b", name("beta")),
            delta("b", piece("{\"q\": 1}")),
            finished("b", "beta", flow_like_types::json::json!({"q": 2})),
            finished("c", "gamma", flow_like_types::json::json!({})),
        ] {
            reader.apply(item, sent);
            events.extend(reader.take_events());
        }

        let ready = |ordinal, internal: &str, name: &str, arguments| {
            RoundEvent::Ready(
                ordinal,
                ReadyCall {
                    internal_call_id: internal.into(),
                    id: format!("call_{internal}"),
                    name: name.into(),
                    arguments,
                },
            )
        };
        assert_eq!(
            events,
            vec![
                ready(0, "a", "alpha", flow_like_types::json::json!({"q": 1})),
                ready(1, "b", "beta", flow_like_types::json::json!({"q": 1})),
                RoundEvent::Revised("b".into()),
                ready(2, "c", "gamma", flow_like_types::json::json!({})),
            ]
        );
        let (round, _) = reader.finish(sent);
        let ids: Vec<&str> = round
            .calls
            .iter()
            .map(|call| call.internal_call_id.as_str())
            .collect();
        assert_eq!(ids, vec!["a", "b", "c"]);
    }
}
