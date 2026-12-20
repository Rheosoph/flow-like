//! Prices that providers state in their responses. Rig keeps only token counts, so the price in a
//! response's `usage` (OpenRouter, and the hosted relay, which forwards OpenRouter's frames) is
//! read where the body passes through [`crate::authorization::AuthorizedHttpClient`]. The same
//! pass notes which cache counts a response stated: Rig reports 0 both for a cache miss and for a
//! provider that says nothing, the raw body tells them apart.

use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
};

use crate::response::{CacheReport, Usage};
use futures::StreamExt;
use rig::completion::Usage as RigUsage;
use rig::http_client::sse::BoxedStream;
use serde_json::Value;

/// A usage frame is a few hundred bytes. Longer lines are content and are not parsed.
const MAX_USAGE_LINE: usize = 64 * 1024;

tokio::task_local! {
    static CURRENT: CostMeter;
}

/// Sums the prices providers state, in USD, for the requests sent while it measures.
#[derive(Clone, Debug, Default)]
pub struct CostMeter(Arc<Mutex<Tally>>);

#[derive(Debug, Default)]
struct Tally {
    cost: Option<f64>,
    cache: CacheReport,
}

impl CostMeter {
    /// Runs `future`; the requests it sends report their stated price to this meter, including
    /// the parts of their streamed bodies read later. Rig sends a streamed request on the first
    /// poll of the stream it returns, so each `stream.next()` runs under `measure` as well.
    pub async fn measure<F: Future>(&self, future: F) -> F::Output {
        CURRENT.scope(self.clone(), future).await
    }

    /// The price stated since the last take. `None` when no response stated one.
    pub fn take(&self) -> Option<f64> {
        self.tally().cost.take()
    }

    /// The cache counts the responses stated since the last take.
    pub fn take_cache_report(&self) -> CacheReport {
        std::mem::take(&mut self.tally().cache)
    }

    /// A call's usage with the stated price and the stated cache counts, both taken from this
    /// meter.
    pub fn settle(&self, usage: RigUsage) -> Usage {
        let mut usage = Usage::from_rig(usage).with_cache_report(self.take_cache_report());
        usage.cost = self.take();
        usage
    }

    fn add(&self, cost: f64) {
        let mut tally = self.tally();
        tally.cost = Some(tally.cost.unwrap_or(0.0) + cost);
    }

    fn note_cache(&self, report: CacheReport) {
        self.tally().cache.merge(report);
    }

    fn tally(&self) -> MutexGuard<'_, Tally> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub(crate) fn current() -> Option<CostMeter> {
    CURRENT.try_with(CostMeter::clone).ok()
}

/// For clients that read the response themselves and so bypass the HTTP-level pass.
pub(crate) fn note_reported(report: CacheReport) {
    if let Some(meter) = current() {
        meter.note_cache(report);
    }
}

pub(crate) fn record_body(meter: &CostMeter, body: &[u8]) {
    let costs = mentions(body, b"\"cost\"");
    let caches = mentions(body, b"\"cache");
    if !costs && !caches {
        return;
    }
    let Ok(event) = serde_json::from_slice::<Value>(body) else {
        return;
    };
    if let Some(cost) = costs.then(|| stated_cost(&event)).flatten() {
        meter.add(cost);
    }
    if caches {
        meter.note_cache(stated_cache(&event));
    }
}

/// Passes a server-sent event stream through unchanged and records the price its usage frame
/// states.
pub(crate) fn record_stream(meter: CostMeter, mut body: BoxedStream) -> BoxedStream {
    Box::pin(async_stream::stream! {
        let mut line = Vec::new();
        while let Some(chunk) = body.next().await {
            if let Ok(chunk) = &chunk {
                for piece in chunk.split_inclusive(|byte| *byte == b'\n') {
                    if line.len() < MAX_USAGE_LINE {
                        line.extend_from_slice(piece);
                    }
                    if piece.ends_with(b"\n") {
                        record_event(&meter, &line);
                        line.clear();
                    }
                }
            }
            yield chunk;
        }
        record_event(&meter, &line);
    })
}

fn record_event(meter: &CostMeter, line: &[u8]) {
    if let Some(data) = line.trim_ascii().strip_prefix(b"data:") {
        record_body(meter, data.trim_ascii());
    }
}

fn mentions(body: &[u8], needle: &[u8]) -> bool {
    body.windows(needle.len()).any(|window| window == needle)
}

/// Where each provider puts a cache count: OpenAI-compatible chat (also OpenRouter, Azure,
/// Bedrock), Responses (plain and in the `response.completed` event), Anthropic Messages (plain
/// and in `message_start`), Gemini/Vertex, and llama.cpp's timings.
const READ_COUNTS: [&str; 8] = [
    "/usage/prompt_tokens_details/cached_tokens",
    "/usage/input_tokens_details/cached_tokens",
    "/response/usage/input_tokens_details/cached_tokens",
    "/usage/cache_read_input_tokens",
    "/message/usage/cache_read_input_tokens",
    "/usageMetadata/cachedContentTokenCount",
    "/response/usageMetadata/cachedContentTokenCount",
    "/timings/cache_n",
];
const WRITE_COUNTS: [&str; 3] = [
    "/usage/prompt_tokens_details/cache_write_tokens",
    "/usage/cache_creation_input_tokens",
    "/message/usage/cache_creation_input_tokens",
];

fn stated_cache(event: &Value) -> CacheReport {
    let states = |paths: &[&str]| {
        paths
            .iter()
            .any(|path| event.pointer(path).is_some_and(Value::is_number))
    };
    CacheReport {
        read: states(&READ_COUNTS),
        write: states(&WRITE_COUNTS),
    }
}

/// OpenRouter's `usage.cost`; with the caller's own provider key (BYOK) that is only OpenRouter's
/// fee, and the provider's charge follows in `cost_details.upstream_inference_cost`.
fn stated_cost(event: &Value) -> Option<f64> {
    let usage = event.get("usage")?;
    let price = |value: Option<&Value>| {
        value
            .and_then(Value::as_f64)
            .filter(|cost| cost.is_finite() && *cost >= 0.0)
    };
    let cost = price(usage.get("cost"))?;
    let upstream = usage
        .get("is_byok")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        .then(|| price(usage.pointer("/cost_details/upstream_inference_cost")))
        .flatten()
        .unwrap_or(0.0);
    Some(cost + upstream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use futures::stream;

    fn sse(frames: &[&str]) -> BoxedStream {
        let body = frames
            .iter()
            .map(|frame| format!("data: {frame}\n\n"))
            .collect::<String>();
        let (head, tail) = body.split_at(body.len() / 2);
        let chunks = vec![
            Ok(Bytes::from(head.to_owned())),
            Ok(Bytes::from(tail.to_owned())),
        ];
        Box::pin(stream::iter(chunks))
    }

    async fn drain(body: BoxedStream) -> Vec<u8> {
        body.map(|chunk| chunk.unwrap().to_vec()).concat().await
    }

    #[tokio::test]
    async fn a_streamed_usage_frame_states_the_price_and_the_bytes_pass_unchanged() {
        let frames = [
            r#"{"choices":[{"delta":{"content":"Hi"}}],"usage":null}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":3,"cost":0.0042}}"#,
            "[DONE]",
        ];
        let meter = CostMeter::default();
        let original = drain(sse(&frames)).await;

        let passed = drain(record_stream(meter.clone(), sse(&frames))).await;

        assert_eq!(passed, original);
        assert_eq!(meter.take(), Some(0.0042));
        assert_eq!(meter.take(), None);
    }

    #[test]
    fn a_completion_body_states_the_price() {
        let meter = CostMeter::default();
        record_body(
            &meter,
            br#"{"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":1,"cost":0.5}}"#,
        );
        record_body(
            &meter,
            br#"{"usage":{"prompt_tokens":1,"completion_tokens":1}}"#,
        );
        assert_eq!(meter.take(), Some(0.5));
    }

    #[test]
    fn byok_adds_the_upstream_charge_to_the_fee() {
        let byok = serde_json::json!({"usage": {
            "cost": 0.001,
            "is_byok": true,
            "cost_details": {"upstream_inference_cost": 0.02},
        }});
        let credits = serde_json::json!({"usage": {
            "cost": 0.001,
            "cost_details": {"upstream_inference_cost": 0.02},
        }});
        assert_eq!(stated_cost(&byok), Some(0.021));
        assert_eq!(stated_cost(&credits), Some(0.001));
    }

    #[test]
    fn negative_or_missing_prices_are_not_prices() {
        for event in [
            serde_json::json!({"usage": {"cost": -1.0}}),
            serde_json::json!({"usage": {"cost": "0.1"}}),
            serde_json::json!({"usage": null}),
            serde_json::json!({"cost": 0.1}),
        ] {
            assert_eq!(stated_cost(&event), None, "{event}");
        }
    }

    #[tokio::test]
    async fn only_requests_sent_while_measuring_find_the_meter() {
        let meter = CostMeter::default();
        assert!(current().is_none());
        let inside = meter.measure(async { current() }).await;
        inside.unwrap().add(0.25);
        assert_eq!(meter.take(), Some(0.25));
    }

    fn cached_after(body: &str) -> Option<u32> {
        let meter = CostMeter::default();
        record_body(&meter, body.as_bytes());
        let usage = meter.settle(RigUsage::new());
        usage.prompt_tokens_details.and_then(|d| d.cached_tokens)
    }

    #[test]
    fn each_provider_shape_tells_a_reported_zero_from_silence() {
        let reported_zero = [
            r#"{"usage":{"prompt_tokens":9,"prompt_tokens_details":{"cached_tokens":0}}}"#,
            r#"{"usage":{"input_tokens":9,"input_tokens_details":{"cached_tokens":0}}}"#,
            r#"{"type":"response.completed","response":{"usage":{"input_tokens_details":{"cached_tokens":0}}}}"#,
            r#"{"type":"message_start","message":{"usage":{"input_tokens":9,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#,
            r#"{"usage":{"input_tokens":9,"cache_read_input_tokens":0}}"#,
            r#"{"usageMetadata":{"promptTokenCount":9,"cachedContentTokenCount":0}}"#,
            r#"{"choices":[],"timings":{"cache_n":0,"prompt_n":9}}"#,
        ];
        let silent = [
            r#"{"usage":{"prompt_tokens":9,"completion_tokens":1}}"#,
            r#"{"usage":{"prompt_tokens":9,"prompt_tokens_details":{"audio_tokens":0}}}"#,
            r#"{"usage":{"prompt_tokens":9,"prompt_tokens_details":{"cached_tokens":null}}}"#,
            r#"{"usageMetadata":{"promptTokenCount":9}}"#,
            r#"{"prompt_eval_count":9,"eval_count":2,"done":true}"#,
            r#"{"choices":[{"delta":{"content":"cache"}}],"usage":null}"#,
        ];
        for body in reported_zero {
            assert_eq!(cached_after(body), Some(0), "{body}");
        }
        for body in silent {
            assert_eq!(cached_after(body), None, "{body}");
        }
    }

    #[test]
    fn a_stated_count_is_not_lost_and_writes_are_reported_apart() {
        let meter = CostMeter::default();
        record_body(
            &meter,
            br#"{"usage":{"prompt_tokens":9,"prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0}}}"#,
        );
        let mut rig = RigUsage::new();
        rig.input_tokens = 9;
        rig.cached_input_tokens = 4;
        let details = meter.settle(rig).prompt_tokens_details.unwrap();
        assert_eq!(details.cached_tokens, Some(4));
        assert_eq!(details.cache_write_tokens, Some(0));

        let meter = CostMeter::default();
        record_body(
            &meter,
            br#"{"usage":{"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}"#,
        );
        let mut rig = RigUsage::new();
        rig.cache_creation_input_tokens = 7;
        let details = meter.settle(rig).prompt_tokens_details.unwrap();
        assert_eq!(details.cached_tokens, Some(0));
        assert_eq!(details.cache_write_tokens, Some(7));
    }

    #[tokio::test]
    async fn a_streamed_usage_frame_reports_a_cache_miss_and_a_take_resets_it() {
        let frames = [
            r#"{"choices":[{"delta":{"content":"Hi"}}],"usage":null}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":12,"prompt_tokens_details":{"cached_tokens":0}}}"#,
            "[DONE]",
        ];
        let meter = CostMeter::default();
        drain(record_stream(meter.clone(), sse(&frames))).await;

        assert_eq!(
            meter.take_cache_report(),
            CacheReport {
                read: true,
                write: false
            }
        );
        assert_eq!(meter.take_cache_report(), CacheReport::default());
    }
}
