//! Prices that providers state in their responses. Rig keeps only token counts, so the price in a
//! response's `usage` (OpenRouter, and the hosted relay, which forwards OpenRouter's frames) is
//! read where the body passes through [`crate::authorization::AuthorizedHttpClient`].

use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
};

use futures::StreamExt;
use rig::http_client::sse::BoxedStream;
use serde_json::Value;

/// A usage frame is a few hundred bytes. Longer lines are content and are not parsed.
const MAX_USAGE_LINE: usize = 64 * 1024;

tokio::task_local! {
    static CURRENT: CostMeter;
}

/// Sums the prices providers state, in USD, for the requests sent while it measures.
#[derive(Clone, Debug, Default)]
pub struct CostMeter(Arc<Mutex<Option<f64>>>);

impl CostMeter {
    /// Runs `future`; the requests it sends report their stated price to this meter, including
    /// the parts of their streamed bodies read later. Rig sends a streamed request on the first
    /// poll of the stream it returns, so each `stream.next()` runs under `measure` as well.
    pub async fn measure<F: Future>(&self, future: F) -> F::Output {
        CURRENT.scope(self.clone(), future).await
    }

    /// The price stated since the last take. `None` when no response stated one.
    pub fn take(&self) -> Option<f64> {
        self.total().take()
    }

    fn add(&self, cost: f64) {
        let mut total = self.total();
        *total = Some(total.unwrap_or(0.0) + cost);
    }

    fn total(&self) -> MutexGuard<'_, Option<f64>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub(crate) fn current() -> Option<CostMeter> {
    CURRENT.try_with(CostMeter::clone).ok()
}

pub(crate) fn record_body(meter: &CostMeter, body: &[u8]) {
    if !mentions_cost(body) {
        return;
    }
    if let Some(cost) = serde_json::from_slice(body)
        .ok()
        .as_ref()
        .and_then(stated_cost)
    {
        meter.add(cost);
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

fn mentions_cost(body: &[u8]) -> bool {
    body.windows(6).any(|window| window == b"\"cost\"")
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
}
