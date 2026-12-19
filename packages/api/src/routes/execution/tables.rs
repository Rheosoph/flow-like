use crate::{
    error::ApiError,
    execution::{TokenType, verify_execution_jwt},
    routes::app::db::{ConnectionAccess, connect_app_database, validate_table_name},
    state::AppState,
    table_commit::{self, CommitError},
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

#[derive(Deserialize, Serialize, ToSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum CommitScope {
    /// The app's database.
    App,
    /// The database of the user the run acts as.
    User,
}

#[derive(Deserialize, Serialize, ToSchema)]
pub struct CommitTableRequest {
    /// Whose database holds the table.
    scope: CommitScope,
    /// Table branch; only `main` is supported.
    branch: String,
    /// Name of the table the rows were appended to.
    table: String,
    /// Id of the append, `{run_id}/{unique}`; the transaction carries the same id.
    append_id: String,
    /// Base64 of a Lance protobuf `Transaction` describing an uncommitted append.
    transaction: String,
}

#[derive(Serialize, ToSchema)]
pub struct CommitTableResponse {
    /// Table version that contains the appended rows.
    version: u64,
    /// An earlier commit had already added the rows; they were not added again.
    already_committed: bool,
}

impl From<CommitError> for ApiError {
    fn from(error: CommitError) -> Self {
        match error {
            CommitError::Invalid(m) => ApiError::bad_request(m),
            CommitError::NotFound(m) => ApiError::not_found(m),
            CommitError::Unavailable(m) => ApiError::service_unavailable(m),
        }
    }
}

/// POST /execution/tables/commit
///
/// Commits rows a run has already written to a table as new data files. Appends from
/// several runs to the same table are merged into one table version. Each append is
/// added at most once, however often it is sent.
#[utoipa::path(
    post,
    path = "/execution/tables/commit",
    tag = "execution",
    request_body = CommitTableRequest,
    responses(
        (status = 200, description = "The appended rows are part of the returned table version", body = CommitTableResponse),
        (status = 202, description = "The append was queued for commit; the run looks for it in the table and commits it itself if it does not appear in time"),
        (status = 400, description = "Invalid transaction, append id, table name or branch"),
        (status = 401, description = "Missing or invalid executor credentials"),
        (status = 404, description = "The table does not exist, or this deployment does not group commits; the run commits the rows itself"),
        (status = 503, description = "The commit could not be completed; the run commits the rows itself")
    ),
    security(("executor_jwt" = []))
)]
#[tracing::instrument(name = "POST /execution/tables/commit", skip(state, headers, body))]
pub async fn commit_table(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CommitTableRequest>,
) -> Result<Response, ApiError> {
    commit(state, headers, body, true).await
}

/// POST /execution/tables/commit/owned
///
/// A commit another API instance forwarded to this one, the instance that commits the
/// table. It is committed here, never forwarded again.
#[utoipa::path(
    post,
    path = "/execution/tables/commit/owned",
    tag = "execution",
    request_body = CommitTableRequest,
    responses(
        (status = 200, description = "The appended rows are part of the returned table version", body = CommitTableResponse),
        (status = 400, description = "Invalid transaction, append id, table name or branch"),
        (status = 401, description = "Missing or invalid executor credentials"),
        (status = 404, description = "The table does not exist, or this deployment does not group commits"),
        (status = 503, description = "The commit could not be completed")
    ),
    security(("executor_jwt" = []))
)]
#[tracing::instrument(
    name = "POST /execution/tables/commit/owned",
    skip(state, headers, body)
)]
pub async fn commit_owned_table(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CommitTableRequest>,
) -> Result<Response, ApiError> {
    commit(state, headers, body, false).await
}

async fn commit(
    state: AppState,
    headers: HeaderMap,
    body: CommitTableRequest,
    may_forward: bool,
) -> Result<Response, ApiError> {
    let authorization = headers
        .get(header::AUTHORIZATION)
        .ok_or(ApiError::UNAUTHORIZED)?;
    let token = authorization
        .to_str()
        .ok()
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or(ApiError::UNAUTHORIZED)?;
    let claims = verify_execution_jwt(token).map_err(|_| ApiError::UNAUTHORIZED)?;
    // Shadow runs hold read-only storage credentials and must not write through the API.
    if claims.token_type != TokenType::Executor || claims.shadow == Some(true) {
        return Err(ApiError::forbidden(
            "Only a writing run may commit table appends",
        ));
    }
    validate_table_name(&body.table)?;
    if body.branch != "main" {
        return Err(ApiError::bad_request(format!(
            "Unsupported branch {:?}; only \"main\" is supported",
            body.branch
        )));
    }
    let prepared = table_commit::decode_transaction(&body.transaction)?;
    if prepared.append_id != body.append_id
        || !table_commit::belongs_to_run(&prepared.append_id, &claims.run_id)
    {
        return Err(ApiError::bad_request(
            "The append id must match the transaction's and belong to the run",
        ));
    }
    let user_sub = (body.scope == CommitScope::User).then(|| claims.sub.clone());

    if !table_commit::batches_in_process() {
        #[cfg(feature = "sqs")]
        if let Some(queue) = table_commit::queue::configured().await {
            let queued = table_commit::queue::QueuedAppend {
                app_id: claims.app_id.clone(),
                user_sub,
                table: body.table.clone(),
                transaction: body.transaction,
                event_id: claims.event_id.clone(),
            };
            queue.send(&queued).await.map_err(|error| {
                tracing::warn!(app_id = %claims.app_id, table = %body.table, %error, "queuing a table append failed");
                ApiError::from(error)
            })?;
            return Ok(axum::http::StatusCode::ACCEPTED.into_response());
        }
        return Err(ApiError::not_found(
            "This deployment does not group table commits",
        ));
    }

    if may_forward && let Some(router) = table_commit::routing::configured() {
        let key =
            table_commit::routing::table_key(&claims.app_id, user_sub.as_deref(), &body.table);
        if let Some(owner) = router.owner(&key).await {
            match router.forward(owner, authorization, &body).await {
                Ok(response) => return Ok(response),
                Err(error) => {
                    tracing::warn!(app_id = %claims.app_id, table = %body.table, %error, "table commit: the owner did not answer; committing here");
                }
            }
        }
    }

    let connection = connect_app_database(
        &state,
        user_sub.as_deref(),
        &claims.app_id,
        ConnectionAccess::Write,
    )
    .await?;
    let rows = table_commit::appended_rows(&prepared.transaction);
    let committed = table_commit::batcher()
        .submit(connection, &body.table, &claims.app_id, prepared)
        .await
        .map_err(|error| {
            tracing::warn!(app_id = %claims.app_id, table = %body.table, error = %error, "table commit failed");
            ApiError::from(error)
        })?;
    if user_sub.is_none() && !committed.already {
        crate::push_trigger::rows_added(
            &state,
            crate::push_trigger::TableAppend {
                app_id: claims.app_id.clone(),
                table: body.table.clone(),
                rows,
                version: Some(committed.version),
                appender: crate::push_trigger::Appender::Event(claims.event_id.clone()),
            },
        )
        .await;
    }
    Ok(Json(CommitTableResponse {
        version: committed.version,
        already_committed: committed.already,
    })
    .into_response())
}
