//! What the live bot-host tests share: a loopback embedding endpoint for memory, inbox entries,
//! workspace databases and the runtime the turns run on.
#![allow(dead_code)]

use chrono::DateTime;
use flow_like::{
    bit::{Bit, BitTypes},
    flow_like_model_provider::provider::{EmbeddingModelProvider, ModelProvider, Pooling, Prefix},
    flow_like_storage::lancedb::{Connection, connect},
};
use flow_like_bot_host::host::{Alert, TurnEvents, TurnInfo};
use flow_like_bot_memory::{llm::Embedder, testing::HashEmbedder};
use flow_like_local_bots::InboxEntry;
use flow_like_types::inbox::{InboxEntryKind, plain_envelope};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, LazyLock},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

pub const EMBEDDING_BIT: &str = "live-e2e-embedding";
pub const EMBEDDING_MODEL: &str = "text-embedding-3-small";
pub const EMBEDDING_DIMENSION: usize = 1536;

pub fn embedding_bit() -> Bit {
    Bit {
        id: EMBEDDING_BIT.into(),
        bit_type: BitTypes::Embedding,
        parameters: serde_json::to_value(EmbeddingModelProvider {
            languages: vec!["en".into()],
            vector_length: EMBEDDING_DIMENSION as u32,
            input_length: 8_000,
            prefix: Prefix {
                query: String::new(),
                paragraph: String::new(),
            },
            pooling: Pooling::None,
            provider: ModelProvider {
                provider_name: "openai".into(),
                model_id: Some(EMBEDDING_MODEL.into()),
                version: None,
                api_surface: None,
                params: None,
            },
            remote: None,
        })
        .unwrap(),
        ..Default::default()
    }
}

/// An OpenAI-compatible `/embeddings` endpoint on loopback that answers with the memory engine's
/// deterministic test embedder, so recall needs no hosted model.
pub async fn embedding_endpoint() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let embedder = Arc::new(HashEmbedder::new(EMBEDDING_MODEL, EMBEDDING_DIMENSION));
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let embedder = embedder.clone();
            tokio::spawn(async move {
                let Some(body) = read_request_body(&mut socket).await else {
                    return;
                };
                let request: Value = serde_json::from_slice(&body).unwrap_or_default();
                let inputs: Vec<String> = match &request["input"] {
                    Value::String(text) => vec![text.clone()],
                    Value::Array(items) => items
                        .iter()
                        .map(|item| item.as_str().unwrap_or_default().to_string())
                        .collect(),
                    _ => Vec::new(),
                };
                let vectors = embedder.embed_documents(&inputs).await.unwrap_or_default();
                let answer = json!({
                    "object": "list",
                    "model": EMBEDDING_MODEL,
                    "data": vectors.iter().enumerate().map(|(index, vector)| json!({
                        "object": "embedding", "index": index, "embedding": vector,
                    })).collect::<Vec<_>>(),
                    "usage": { "prompt_tokens": 0, "total_tokens": 0 },
                })
                .to_string();
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    answer.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(answer.as_bytes()).await;
            });
        }
    });
    format!("http://{address}/v1")
}

async fn read_request_body(socket: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&buffer[..end]).to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        while buffer.len() < end + 4 + length {
            let read = socket.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        return Some(buffer[end + 4..end + 4 + length].to_vec());
    }
}

pub fn entry(
    conversation_id: &str,
    message_id: &str,
    sender_id: &str,
    seq: i64,
    at: i64,
    body: Value,
) -> InboxEntry {
    static OPENED_MS: LazyLock<i64> = LazyLock::new(|| chrono::Utc::now().timestamp_millis());
    let created_at = DateTime::from_timestamp_millis(*OPENED_MS + at)
        .unwrap()
        .fixed_offset();
    InboxEntry {
        id: format!("e_{message_id}"),
        message_id: message_id.into(),
        conversation_id: conversation_id.into(),
        sender_id: sender_id.into(),
        kind: InboxEntryKind::Message,
        envelope: plain_envelope(body),
        created_at,
        seq: Some(seq),
        cursor: format!("{}:e_{message_id}", created_at.timestamp_micros()),
    }
}

pub fn query_number(query: &[(&'static str, String)], name: &str) -> Option<i64> {
    query
        .iter()
        .find(|(key, _)| *key == name)
        .and_then(|(_, value)| value.parse().ok())
}

/// The tool a `<tool_start>` frame announces.
pub fn tool_started(frame: &str) -> Option<String> {
    let payload = frame
        .strip_prefix("<tool_start>")?
        .strip_suffix("</tool_start>")?;
    serde_json::from_str::<Value>(payload)
        .ok()?
        .get("tool")?
        .as_str()
        .map(str::to_string)
}

pub struct Quiet;

impl TurnEvents for Quiet {
    fn turn(&self, _: &TurnInfo) {}
    fn alert(&self, alert: &Alert) {
        eprintln!("ALERT {alert:?}");
    }
}

pub async fn workspace(dir: &Path, bot_id: &str) -> Connection {
    let path = dir.join(bot_id);
    std::fs::create_dir_all(&path).unwrap();
    connect(path.to_str().unwrap()).execute().await.unwrap()
}

/// In a debug build a turn's memory compaction plans a Lance merge_insert deeper than tokio's
/// 2 MiB worker stack, so the live runs get bigger worker stacks.
pub fn live(run: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_stack_size(16 * 1024 * 1024)
        .enable_all()
        .build()
        .unwrap()
        .block_on(run);
}
