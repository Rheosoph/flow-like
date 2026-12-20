//! Scheduler fires delivered through the SQS queue: many fires per invocation, one API call.

use crate::{ScheduledEventPayload, build_idempotency_key, scheduler_context_value};
use serde::{Deserialize, Serialize};

pub const MAX_FIRES_PER_REQUEST: usize = 200;

#[derive(Debug, Deserialize)]
pub struct SqsEvent {
    #[serde(rename = "Records")]
    pub records: Vec<SqsRecord>,
}

#[derive(Debug, Deserialize)]
pub struct SqsRecord {
    #[serde(rename = "messageId")]
    pub message_id: String,
    pub body: String,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct BatchFire {
    pub event_id: String,
    pub sink_type: String,
    pub scheduled_time: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Serialize)]
pub struct BatchRequest<'a> {
    pub fires: &'a [&'a BatchFire],
}

#[derive(Debug, Deserialize)]
pub struct BatchResponse {
    pub results: Vec<BatchResult>,
}

#[derive(Debug, Deserialize)]
pub struct BatchResult {
    pub index: usize,
    #[serde(default)]
    pub retry: bool,
    #[serde(default)]
    pub missing_sink: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct ItemFailure {
    #[serde(rename = "itemIdentifier")]
    pub item_identifier: String,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct SqsResponse {
    #[serde(rename = "batchItemFailures")]
    pub batch_item_failures: Vec<ItemFailure>,
}

impl SqsResponse {
    pub fn failing(ids: impl IntoIterator<Item = String>) -> Self {
        Self {
            batch_item_failures: ids
                .into_iter()
                .map(|item_identifier| ItemFailure { item_identifier })
                .collect(),
        }
    }
}

/// A fire read from the queue, with what the consumer needs to answer for it afterwards.
#[derive(Debug, PartialEq)]
pub struct QueuedFire {
    pub message_id: String,
    pub schedule_arn: Option<String>,
    pub fire: BatchFire,
}

/// The fires of the readable messages. A message that is not a scheduler payload can never
/// succeed, so it is dropped with a log instead of being redelivered into the dead-letter queue.
pub fn queued_fires(records: Vec<SqsRecord>) -> Vec<QueuedFire> {
    records
        .into_iter()
        .filter_map(|record| {
            let payload = match serde_json::from_str::<ScheduledEventPayload>(&record.body) {
                Ok(payload) => payload,
                Err(error) => {
                    tracing::error!(message_id = %record.message_id, %error, "Dropping an unreadable schedule message");
                    return None;
                }
            };
            Some(queued(record.message_id, payload))
        })
        .collect()
}

fn queued(message_id: String, payload: ScheduledEventPayload) -> QueuedFire {
    let idempotency_key = build_idempotency_key(&payload, &format!("sqs:{message_id}"));
    QueuedFire {
        schedule_arn: scheduler_context_value(&payload.schedule_arn).map(str::to_string),
        fire: BatchFire {
            scheduled_time: scheduler_context_value(&payload.scheduled_time).map(str::to_string),
            event_id: payload.event_id,
            sink_type: "cron".to_string(),
            idempotency_key,
        },
        message_id,
    }
}

/// The messages to deliver again, from the API's per-fire answers. Fires the API did not answer
/// for are delivered again too.
pub fn failed_messages(fires: &[QueuedFire], response: &BatchResponse) -> Vec<String> {
    let answered: std::collections::HashMap<usize, &BatchResult> = response
        .results
        .iter()
        .map(|result| (result.index, result))
        .collect();
    fires
        .iter()
        .enumerate()
        .filter(|(index, _)| answered.get(index).is_none_or(|result| result.retry))
        .map(|(_, fire)| fire.message_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, body: &str) -> SqsRecord {
        SqsRecord {
            message_id: id.into(),
            body: body.into(),
        }
    }

    fn body(event: &str) -> String {
        serde_json::json!({
            "event_id": event,
            "schedule_arn": "arn:aws:scheduler:eu-west-1:1:schedule/g/n",
            "scheduled_time": "2026-12-19T10:00:00Z",
            "execution_id": "<aws.scheduler.execution-id>",
            "attempt_number": "<aws.scheduler.attempt-number>"
        })
        .to_string()
    }

    #[test]
    fn readable_messages_become_fires_with_the_schedulers_idempotency_key() {
        let fires = queued_fires(vec![record("m1", &body("e1")), record("m2", "not json")]);
        assert_eq!(fires.len(), 1);
        assert_eq!(fires[0].message_id, "m1");
        assert_eq!(fires[0].fire.event_id, "e1");
        assert_eq!(
            fires[0].fire.idempotency_key,
            "aws-scheduler:arn:aws:scheduler:eu-west-1:1:schedule/g/n:2026-12-19T10:00:00Z"
        );
    }

    #[test]
    fn only_retryable_and_unanswered_fires_are_reported_failed() {
        let fires = queued_fires(vec![
            record("m1", &body("e1")),
            record("m2", &body("e2")),
            record("m3", &body("e3")),
        ]);
        let response: BatchResponse = serde_json::from_value(serde_json::json!({
            "results": [
                {"index": 0, "retry": false},
                {"index": 1, "retry": true, "error": "later"}
            ]
        }))
        .unwrap();
        assert_eq!(failed_messages(&fires, &response), vec!["m2", "m3"]);
    }
}
