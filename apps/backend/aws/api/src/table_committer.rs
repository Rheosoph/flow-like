use std::{
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

use aws_lambda_events::sqs::{BatchItemFailure, SqsBatchResponse, SqsEvent, SqsMessage};
use flow_like_api::{
    state::AppState,
    table_commit::queue::{Delivery, commit_delivered},
};
use flow_like_aws_data::dsql::DsqlDatabase;
use lambda_http::{Error, LambdaEvent, lambda_runtime, service_fn};
use tracing::Instrument;

use crate::{bootstrap, telemetry::Telemetry};

/// Selects what the image runs; `table-committer` commits the queued table appends.
pub const ROLE_ENV: &str = "FLOW_LIKE_API_ROLE";
pub const ROLE: &str = "table-committer";

pub fn selected() -> bool {
    std::env::var(ROLE_ENV).is_ok_and(|role| role == ROLE)
}

pub async fn run(telemetry: Telemetry) -> Result<(), Error> {
    let dsql = flow_like_aws_data::dsql::DsqlConfig::from_env()?;
    let api = bootstrap::initialize(flow_like_aws_data::dsql::DEFAULT_APPLICATION_NAME, dsql)
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            parent: None,
            "table_committer.initialize"
        ))
        .await?;
    telemetry.flush().await;
    lambda_runtime::run(service_fn(move |event: LambdaEvent<SqsEvent>| {
        let (state, dsql, telemetry) = (api.state.clone(), api.dsql.clone(), telemetry.clone());
        async move {
            let failed = commit(state, dsql, event.payload).await;
            telemetry.flush().await;
            Ok::<_, Error>(SqsBatchResponse {
                batch_item_failures: failed
                    .into_iter()
                    .map(|item_identifier| BatchItemFailure { item_identifier })
                    .collect(),
            })
        }
    }))
    .await
}

/// Returns the messages that were not committed. The queue dead-letters them on their
/// first failure: their runs commit them themselves, so they are kept only for inspection.
async fn commit(state: AppState, dsql: Option<Arc<DsqlDatabase>>, event: SqsEvent) -> Vec<String> {
    if let Some(database) = dsql
        && let Err(error) = database.refresh_token_if_stale().await
    {
        tracing::warn!(%error, "Aurora DSQL token refresh failed before table commits");
    }
    let deliveries = event.records.into_iter().filter_map(delivery).collect();
    commit_delivered(&state, deliveries).await
}

fn delivery(message: SqsMessage) -> Option<Delivery> {
    let sent_at = message
        .attributes
        .get("SentTimestamp")
        .and_then(|millis| millis.parse::<u64>().ok())
        .map(|millis| UNIX_EPOCH + Duration::from_millis(millis));
    Some(Delivery {
        id: message.message_id?,
        body: message.body?,
        sent_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_carries_its_body_and_queue_time() {
        let mut message = SqsMessage {
            message_id: Some("m1".into()),
            body: Some("{}".into()),
            ..Default::default()
        };
        message
            .attributes
            .insert("SentTimestamp".into(), "1700000000123".into());
        let received = delivery(message).unwrap();
        assert_eq!(received.id, "m1");
        assert_eq!(received.body, "{}");
        assert_eq!(
            received.sent_at,
            Some(UNIX_EPOCH + Duration::from_millis(1_700_000_000_123))
        );
        assert!(delivery(SqsMessage::default()).is_none());
    }
}
