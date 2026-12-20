//! Async board execution endpoint
//!
//! This endpoint triggers async execution of a board workflow via queue.
//! The job is dispatched to the configured queue backend (Redis, SQS, Kafka)
//! and returns immediately with a run_id for tracking.
//!
//! Flow:
//! 1. Check user access permissions
//! 2. Create a run record in the database
//! 3. Create scoped credentials based on user permissions
//! 4. Dispatch to queue (Redis/SQS/Kafka based on EXECUTION_BACKEND env)
//! 5. Return run_id and poll_token for tracking progress

use crate::{
    ensure_permission,
    entity::{
        execution_run,
        sea_orm_active_enums::{RunMode, RunStatus, RunVariant},
    },
    error::ApiError,
    execution::{
        DispatchRequest, DispatchTrigger, ExecutionJwtParams, TokenType, caller_dispatch_profile,
        format_run_version, is_jwt_configured, payload_storage, sign_execution_jwt,
        try_resolve_wasm_packages,
    },
    middleware::jwt::AppUser,
    permission::role_permission::RolePermissions,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like_types::{anyhow, create_id};
use sea_orm::ActiveValue::Set;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Request body for async board invocation
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct InvokeBoardAsyncRequest {
    /// Node ID to start execution from (required)
    pub node_id: String,
    /// Optional board version as tuple (major, minor, patch) - defaults to latest
    pub version: Option<(u32, u32, u32)>,
    /// Input payload for the execution
    #[schema(value_type = Option<Object>)]
    pub payload: Option<serde_json::Value>,
    /// OAuth tokens keyed by provider name
    #[schema(value_type = Option<Object>)]
    pub oauth_tokens: Option<std::collections::HashMap<String, serde_json::Value>>,
    /// Runtime-configured variables to override board variables
    #[schema(value_type = Option<Object>)]
    pub runtime_variables:
        Option<std::collections::HashMap<String, flow_like::flow::variable::Variable>>,
    /// Optional profile ID to select a specific user profile for execution
    pub profile_id: Option<String>,
}

/// Response from async board invocation
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct InvokeBoardAsyncResponse {
    /// Unique run ID (use this to track progress)
    pub run_id: String,
    /// Current status
    pub status: String,
    /// User JWT for long polling (use in Authorization header)
    pub poll_token: String,
    /// Backend used for dispatch
    pub backend: String,
}

/// POST /apps/{app_id}/board/{board_id}/invoke/async
///
/// Invoke async execution of a board workflow via queue.
/// Uses EXECUTION_BACKEND env var to determine queue (redis, sqs, kafka).
#[utoipa::path(
    post,
    path = "/apps/{app_id}/board/{board_id}/invoke/async",
    tag = "execution",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("board_id" = String, Path, description = "Board ID")
    ),
    request_body = InvokeBoardAsyncRequest,
    responses(
        (status = 200, description = "Async invocation started", body = InvokeBoardAsyncResponse),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Board or requested board version not found"),
        (status = 422, description = "LOCAL_EXECUTION_REQUIRED: the flow runs only on your own device, so a server will not run it"),
        (status = 500, description = "JWT signing not configured")
    )
)]
#[tracing::instrument(
    name = "POST /apps/{app_id}/board/{board_id}/invoke/async",
    skip(state, user, params)
)]
pub async fn invoke_board_async(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, board_id)): Path<(String, String)>,
    Json(mut params): Json<InvokeBoardAsyncRequest>,
) -> Result<Json<InvokeBoardAsyncResponse>, ApiError> {
    super::ensure_connected_app_board_invoke_denied(&user)?;
    let permission = ensure_permission!(user, &app_id, &state, RolePermissions::ExecuteBoards);
    let sub = permission.run_user_id().map_err(|_| {
        crate::error::ApiError::forbidden(
            "Invoking requires a caller that is linked to a user account",
        )
    })?;
    let bot_run =
        crate::bot_flow::BotFlowRun::admit_board(&user, &app_id, &state, &board_id).await?;
    state
        .master_board_shared(&app_id, &board_id, &state, params.version)
        .await?;
    let technical_user_id = permission.technical_user_id().map(ToOwned::to_owned);
    crate::app_activity::touch_for_person(&state, &user, &app_id);
    crate::routes::oauth::authorize_incoming_oauth_tokens(&state, &user, &mut params.oauth_tokens)
        .await?;
    let caller_app_chain = match &user {
        AppUser::ConnectedApp(connected) => Some(connected.app_chain.clone()),
        _ => None,
    };
    let parent_run_id = match &user {
        AppUser::ConnectedApp(connected) => connected.run_id.clone(),
        _ => None,
    };
    let inherited_correlation = match &user {
        AppUser::ConnectedApp(connected) => connected.correlation.clone(),
        _ => None,
    };

    if !is_jwt_configured() {
        return Err(ApiError::internal_error(anyhow!(
            "Execution JWT signing not configured (missing BACKEND_KEY/BACKEND_PUB)"
        )));
    }

    let run_id = create_id();
    let expires_at = chrono::Utc::now().fixed_offset() + chrono::Duration::hours(24);

    let input_payload_len = params
        .payload
        .as_ref()
        .map(|p| {
            serde_json::to_string(p)
                .map(|s| s.len() as i64)
                .unwrap_or(0)
        })
        .unwrap_or(0);

    // Store payload in object storage if present (enables re-run)
    let input_payload_key = if let Some(ref payload) = params.payload {
        let payload_bytes = serde_json::to_vec(payload)
            .map_err(|e| ApiError::internal_error(anyhow!("Failed to serialize payload: {}", e)))?;
        let master_creds = state.master_credentials().await.map_err(|e| {
            ApiError::internal_error(anyhow!("Failed to get master credentials: {}", e))
        })?;
        let store = master_creds
            .to_store(false)
            .await
            .map_err(|e| ApiError::internal_error(anyhow!("Failed to get object store: {}", e)))?;
        let stored =
            payload_storage::store_payload(store.as_generic(), &app_id, &run_id, &payload_bytes)
                .await
                .map_err(|e| ApiError::internal_error(anyhow!("Failed to store payload: {}", e)))?;
        Some(stored.key)
    } else {
        None
    };

    // Inherit the trace root & business keys from the caller, else this is root.
    let mut correlation = inherited_correlation.unwrap_or_default();
    if correlation.trace_id.is_none() {
        correlation.trace_id = parent_run_id.clone().or_else(|| Some(run_id.clone()));
    }
    let correlation_keys = correlation.keys_json();

    let version_label = params.version.map(format_run_version);

    // Async always uses queue mode
    let run = execution_run::ActiveModel {
        id: Set(run_id.clone()),
        board_id: Set(board_id.clone()),
        version: Set(version_label.clone()),
        event_id: Set(None),
        node_id: Set(Some(params.node_id.clone())),
        status: Set(RunStatus::Pending),
        mode: Set(RunMode::Queue),
        run_variant: Set(RunVariant::Primary),
        variant_name: Set(None),
        shadow_of_run_id: Set(None),
        regression_run_id: Set(None),
        log_level: Set(0),
        input_payload_len: Set(input_payload_len),
        input_payload_key: Set(input_payload_key),
        output_payload_len: Set(0),
        error_message: Set(None),
        progress: Set(0),
        current_step: Set(None),
        started_at: Set(None),
        completed_at: Set(None),
        expires_at: Set(Some(expires_at)),
        user_id: Set(Some(sub.clone())),
        technical_user_id: Set(technical_user_id.clone()),
        caller_app_chain: Set(caller_app_chain.clone().map(Into::into)),
        trace_id: Set(correlation.trace_id.clone()),
        parent_run_id: Set(parent_run_id.clone()),
        correlation_keys: Set(correlation_keys.clone()),
        app_id: Set(app_id.clone()),
        created_at: Set(chrono::Utc::now().fixed_offset()),
        updated_at: Set(chrono::Utc::now().fixed_offset()),
        event_version: Set(None),
        nodes: Set(None),
        logs_count: Set(None),
        logs_not_kept: Set(None),
        execution_tier: Set(None),
        host_kind: Set(None),
        memory_peak_mb: Set(None),
        memory_limit_mb: Set(None),
        memory_exhausted: Set(None),
        retry_of_run_id: Set(None),
        retried_as_run_id: Set(None),
        tier_change: Set(None),
    };
    let execution_audit = crate::audit::ExecutionAudit {
        run_id: run_id.clone(),
        app_id: app_id.clone(),
        board_id: board_id.clone(),
        event_id: None,
        node_id: Some(params.node_id.clone()),
        version: version_label,
        board_etag: None,
        mode: RunMode::Queue,
        status: RunStatus::Pending,
        input_payload_len,
        technical_user_id: technical_user_id.clone(),
    };

    crate::entity::caller_apps::insert_run_with_caller_apps(&state.db, run)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "Failed to create run record");
            ApiError::internal_error(anyhow!("Failed to create run record: {}", e))
        })?;
    crate::audit::record_execution_start(&state, &user, execution_audit).await;

    let poll_token = sign_execution_jwt(ExecutionJwtParams {
        user_id: sub.clone(),
        technical_user_id: technical_user_id.clone(),
        run_id: run_id.clone(),
        app_id: app_id.clone(),
        board_id: board_id.clone(),
        event_id: None,
        app_chain: caller_app_chain.clone(),
        correlation: None,
        callback_url: String::new(),
        token_type: TokenType::User,
        ttl_seconds: Some(60 * 60),
        shadow: None,
    })
    .map_err(|e| {
        tracing::error!(error = %e, "Failed to sign user JWT");
        ApiError::internal_error(anyhow!("Failed to sign user JWT: {}", e))
    })?;

    // Resolve independent dispatch inputs concurrently: STS scoped
    // credentials, user profile, and WASM package URLs do not depend on each
    // other and are all on the hot invoke path.
    let (credential_sub, access) = crate::bot_flow::credential_target(
        bot_run.as_ref(),
        &sub,
        crate::credentials::CredentialsAccess::ServerExecute,
    );
    let (credentials_result, (profile, custom_bit_owner), wasm_packages) = {
        use flow_like_types::tokio;
        tokio::join!(
            state.scoped_credentials(&credential_sub, &app_id, access),
            caller_dispatch_profile(&state, &user, &sub, params.profile_id.as_deref(), &app_id),
            try_resolve_wasm_packages(&state, &app_id),
        )
    };
    let credentials = credentials_result?;
    let wasm_packages = wasm_packages?;

    // Convert to SharedCredentials for runtime compatibility
    let shared_credentials = credentials.into_shared_credentials();
    let credentials_json = serde_json::to_string(&shared_credentials)
        .map_err(|e| anyhow!("Failed to serialize credentials: {}", e))?;

    let callback_url =
        std::env::var("API_BASE_URL").unwrap_or_else(|_| "http://localhost:8080".to_string());

    let executor_jwt = sign_execution_jwt(ExecutionJwtParams {
        user_id: sub.clone(),
        technical_user_id: technical_user_id.clone(),
        run_id: run_id.clone(),
        app_id: app_id.clone(),
        board_id: board_id.clone(),
        event_id: None,
        app_chain: caller_app_chain.clone(),
        correlation: correlation.clone().into_option(),
        callback_url: callback_url.clone(),
        token_type: TokenType::Executor,
        ttl_seconds: Some(24 * 60 * 60),
        shadow: None,
    })
    .map_err(|e| {
        tracing::error!(error = %e, "Failed to sign executor JWT");
        ApiError::internal_error(anyhow!("Failed to sign executor JWT: {}", e))
    })?;
    let executor_jwt = crate::bot_flow::bind_executor(bot_run.as_ref(), executor_jwt)?;

    let request = DispatchRequest {
        run_id: run_id.clone(),
        app_id: app_id.clone(),
        board_id,
        board_version: params.version,
        board_etag: None,
        node_id: params.node_id.clone(),
        event_json: None,
        payload: params.payload,
        user_id: sub,
        credentials_json,
        jwt: executor_jwt,
        callback_url,
        oauth_tokens: params.oauth_tokens,
        stream_state: true,
        execution_mode: Some(flow_like::flow::execution::ExecutionMode::Async),
        runtime_variables: params.runtime_variables,
        user_context: Some(permission.to_user_context()),
        profile,
        custom_bit_owner,
        wasm_packages,
        channel: None,
        trigger: DispatchTrigger::User,
        shadow: false,
        artifact: None,
    };

    let response = match state
        .dispatcher
        .dispatch_async(request)
        .await {
                Ok(response) => Ok(response),
                Err(error) => {
                    if let Err(audit_error) = crate::audit::record_execution_dispatch_failure(&state, &run_id, "dispatcher").await {
                        tracing::error!(run_id = %run_id, %audit_error, "Failed to record dispatch failure");
                    }
                    Err(error)
                }
            }
        .map_err(|e| {
            tracing::error!(error = %e, "Failed to dispatch job to queue");
            ApiError::from(e)
        })?;

    Ok(Json(InvokeBoardAsyncResponse {
        run_id,
        status: response.status,
        poll_token,
        backend: response.backend,
    }))
}
