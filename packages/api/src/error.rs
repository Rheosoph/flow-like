use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};

use axum::{Json, http::HeaderValue};

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaLimitDetails {
    pub resource: String,
    pub scope: String,
    pub payer_id: String,
    pub plan: String,
    pub used: i64,
    pub reserved: i64,
    pub requested: i64,
    pub limit: i64,
    pub unit: String,
    pub period_end: Option<String>,
    pub actions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_model_tier: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReportPolicy {
    Ignore,
    Report,
}

#[derive(Debug, Clone)]
pub struct ErrorReport {
    pub id: String,
    pub status_code: u16,
    pub public_code: String,
    pub summary: String,
    pub details: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    status: StatusCode,
    public_code: String,
    public_message: Option<String>,
    report_policy: ReportPolicy,
    report_summary: Option<String>,
    report_details: Option<String>,
    db_conflict: Option<crate::db::DbConflict>,
    quota: Option<Box<QuotaLimitDetails>>,
}

// Associated constants for enum-like usage without parentheses
impl ApiError {
    pub const NOT_FOUND: ApiError = ApiError {
        status: StatusCode::NOT_FOUND,
        public_code: String::new(),
        public_message: None,
        report_policy: ReportPolicy::Ignore,
        report_summary: None,
        report_details: None,
        db_conflict: None,
        quota: None,
    };

    pub const FORBIDDEN: ApiError = ApiError {
        status: StatusCode::FORBIDDEN,
        public_code: String::new(),
        public_message: None,
        report_policy: ReportPolicy::Ignore,
        report_summary: None,
        report_details: None,
        db_conflict: None,
        quota: None,
    };

    pub const UNAUTHORIZED: ApiError = ApiError {
        status: StatusCode::UNAUTHORIZED,
        public_code: String::new(),
        public_message: None,
        report_policy: ReportPolicy::Ignore,
        report_summary: None,
        report_details: None,
        db_conflict: None,
        quota: None,
    };

    pub fn internal_error(err: flow_like_types::Error) -> Self {
        Self::from_caller_error(&err).unwrap_or_else(|| Self::internal(err.to_string()))
    }

    /// The client-safe message, for callers that need to record the same
    /// reason they are about to return.
    pub fn public_message(&self) -> Option<&str> {
        self.public_message.as_deref()
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The stable machine-readable code clients branch on.
    pub fn public_code(&self) -> &str {
        &self.public_code
    }
}

impl ApiError {
    pub fn usage_refresh_pending() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "USAGE_REFRESH_PENDING",
            Some("Your app usage totals are refreshing. Please retry shortly.".into()),
            ReportPolicy::Ignore,
        )
    }

    pub fn board_format_upgrade_required(required: u32, supported: u32) -> Self {
        Self::new(
            StatusCode::UPGRADE_REQUIRED,
            "BOARD_FORMAT_UPGRADE_REQUIRED",
            Some(format!(
                "This board requires format version {required}, but this request supports up to {supported}. Upgrade the client or server to support the required board format."
            )),
            ReportPolicy::Ignore,
        )
    }

    pub(crate) fn from_board_format_error(error: &flow_like_types::Error) -> Option<Self> {
        error
            .downcast_ref::<flow_like::flow::board::format::BoardFormatError>()
            .map(|error| Self::board_format_upgrade_required(error.required, error.supported))
    }

    fn from_board_error(error: &flow_like_types::Error) -> Option<Self> {
        Self::from_board_format_error(error).or_else(|| {
            let missing = error.downcast_ref::<flow_like::flow::board::BoardNotFound>()?;
            // The full chain keeps the object path and the store's answer (NoSuchKey vs a
            // misconfigured bucket) in the log; the client only sees which board is missing.
            tracing::warn!("Not found: {error:#}");
            Some(Self::new(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                Some(missing.to_string()),
                ReportPolicy::Ignore,
            ))
        })
    }

    /// Model selection found nothing this server runs. Only another language model
    /// resolves that, so the client gets the code it answers with a model picker.
    fn from_model_selection_error(error: &flow_like_types::Error) -> Option<Self> {
        use flow_like::profile::NoRunnableModel;
        let message = match error.downcast_ref::<NoRunnableModel>()? {
            NoRunnableModel::InProfile => {
                "None of the language models in this profile can answer in the cloud right now. Add a hosted model to get an answer here."
            }
            NoRunnableModel::Named { .. } => {
                "The selected model runs on your own devices, not in the cloud. Choose a hosted model to get an answer here."
            }
            NoRunnableModel::Unknown { .. } => {
                "The selected model is no longer available. Choose another model to get an answer here."
            }
        };
        tracing::warn!("No runnable model: {error:#}");
        Some(Self::coded(
            StatusCode::BAD_REQUEST,
            crate::routes::ai::global_chat::PROFILE_MODEL_REQUIRED,
            message,
        ))
    }

    /// A core error that names what the caller has to change, as opposed to a fault.
    fn from_caller_error(error: &flow_like_types::Error) -> Option<Self> {
        Self::from_board_error(error).or_else(|| Self::from_model_selection_error(error))
    }

    fn new(
        status: StatusCode,
        public_code: impl Into<String>,
        public_message: Option<String>,
        report_policy: ReportPolicy,
    ) -> Self {
        Self {
            status,
            public_code: public_code.into(),
            public_message,
            report_policy,
            report_summary: None,
            report_details: None,
            db_conflict: None,
            quota: None,
        }
    }

    fn with_report(mut self, summary: impl Into<String>, details: Option<String>) -> Self {
        self.report_summary = Some(summary.into());
        self.report_details = details;
        self
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::error!("Internal error: {}", msg);
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            None,
            ReportPolicy::Report,
        )
        .with_report(msg, None)
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Not found: {}", msg);
        Self::new(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    pub fn bad_request(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Bad request: {}", msg);
        Self::new(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    pub fn unauthorized(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Unauthorized: {}", msg);
        Self::new(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Forbidden: {}", msg);
        Self::new(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Conflict: {}", msg);
        Self::new(
            StatusCode::CONFLICT,
            "CONFLICT",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    pub fn coded(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(status, code, Some(message.into()), ReportPolicy::Ignore)
    }

    /// A named resource is held by another writer for a bounded time. Distinct from
    /// [`Self::conflict`] on purpose: 409 says "your write lost a race, resubmit", 423 says
    /// "nothing was attempted, wait and retry the same request".
    pub fn locked(code: impl Into<String>, msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::debug!("Locked: {}", msg);
        Self::new(StatusCode::LOCKED, code, Some(msg), ReportPolicy::Ignore)
    }

    pub fn payment_required(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Payment required: {}", msg);
        Self::new(
            StatusCode::PAYMENT_REQUIRED,
            "PAYMENT_REQUIRED",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    pub fn purchase_required(msg: impl Into<String>) -> Self {
        Self::new(
            StatusCode::PAYMENT_REQUIRED,
            "PURCHASE_REQUIRED",
            Some(msg.into()),
            ReportPolicy::Ignore,
        )
    }

    pub fn quota_exceeded(details: QuotaLimitDetails) -> Self {
        let message = if matches!(details.scope.as_str(), "app" | "bot" | "bot_group") {
            let scope = match details.scope.as_str() {
                "app" => "app",
                "bot" => "bot",
                _ => "bot in this group",
            };
            format!(
                "The monthly budget for this {scope} does not have enough capacity for this action. View usage or ask an enterprise administrator to approve a higher limit."
            )
        } else {
            format!(
                "Your {} plan does not have enough {} available for this action. View usage to review active reservations and your options.",
                details.plan,
                details.resource.replace('_', " ")
            )
        };
        let mut error = Self::new(
            StatusCode::PAYMENT_REQUIRED,
            "PLAN_LIMIT_EXCEEDED",
            Some(message),
            ReportPolicy::Ignore,
        );
        error.quota = Some(Box::new(details));
        error
    }

    /// A hosted schedule fires more often than the plan allows; `limit` and `requested` are seconds.
    pub fn cron_interval_exceeded(plan: &str, payer_id: &str, limit: i64, requested: i64) -> Self {
        let mut error = Self::quota_exceeded(QuotaLimitDetails {
            resource: "cron_interval".into(),
            scope: "account".into(),
            payer_id: payer_id.into(),
            plan: plan.into(),
            used: 0,
            reserved: 0,
            requested,
            limit,
            unit: "seconds".into(),
            required_model_tier: None,
            period_end: None,
            actions: vec!["upgrade".into()],
        });
        error.public_message = Some(format!(
            "The {plan} plan runs hosted schedules at most once every {}, but this schedule runs every {}. Choose a slower schedule, deploy the event to one of your devices or upgrade your plan.",
            format_interval(limit),
            format_interval(requested)
        ));
        error
    }

    pub fn hosted_model_unavailable(payer_id: &str, plan: &str, required_tier: &str) -> Self {
        let mut error = Self::quota_exceeded(QuotaLimitDetails {
            resource: "hosted_model_access".into(),
            scope: "account".into(),
            payer_id: payer_id.into(),
            plan: plan.into(),
            used: 0,
            reserved: 0,
            requested: 1,
            limit: 0,
            unit: "access".into(),
            required_model_tier: Some(required_tier.into()),
            period_end: None,
            actions: vec![
                "upgrade".into(),
                "use_own_model".into(),
                "choose_included_model".into(),
            ],
        });
        error.public_message = Some(format!(
            "The billing account's {plan} plan does not include this {required_tier} hosted model. Choose an included model, use your own provider, or upgrade the billing account."
        ));
        error
    }

    pub fn gone(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Gone: {}", msg);
        Self::new(StatusCode::GONE, "GONE", Some(msg), ReportPolicy::Ignore)
    }

    pub fn unprocessable(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Unprocessable entity: {}", msg);
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "UNPROCESSABLE_ENTITY",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    pub fn too_many_requests(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Too many requests: {}", msg);
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "TOO_MANY_REQUESTS",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    pub fn service_unavailable(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::error!("Service unavailable: {}", msg);
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            Some("Service unavailable".to_string()),
            ReportPolicy::Report,
        )
        .with_report(msg, None)
    }

    pub fn bad_gateway(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Bad gateway: {}", msg);
        Self::new(
            StatusCode::BAD_GATEWAY,
            "BAD_GATEWAY",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    pub fn gateway_timeout(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Gateway timeout: {}", msg);
        Self::new(
            StatusCode::GATEWAY_TIMEOUT,
            "GATEWAY_TIMEOUT",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    /// A 504 for a request that ran out of its route deadline; the caller logs it.
    pub(crate) fn request_deadline_exceeded(msg: impl Into<String>) -> Self {
        Self::new(
            StatusCode::GATEWAY_TIMEOUT,
            "GATEWAY_TIMEOUT",
            Some(msg.into()),
            ReportPolicy::Ignore,
        )
    }

    pub fn not_implemented(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::warn!("Not implemented: {}", msg);
        Self::new(
            StatusCode::NOT_IMPLEMENTED,
            "NOT_IMPLEMENTED",
            Some(msg),
            ReportPolicy::Ignore,
        )
    }

    // Legacy constructor removed; use `bad_request`/`internal_error`.
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        #[derive(Serialize)]
        struct ErrorEnvelope<'a> {
            error: ErrorBody<'a>,
        }

        #[derive(Serialize)]
        struct ErrorBody<'a> {
            code: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            id: Option<&'a str>,
            message: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            quota: Option<&'a QuotaLimitDetails>,
        }

        let code = if self.public_code.is_empty() {
            match self.status {
                StatusCode::NOT_FOUND => "NOT_FOUND",
                StatusCode::FORBIDDEN => "FORBIDDEN",
                StatusCode::UNAUTHORIZED => "UNAUTHORIZED",
                StatusCode::BAD_REQUEST => "BAD_REQUEST",
                _ => "ERROR",
            }
        } else {
            self.public_code.as_str()
        };

        let public_message = self
            .public_message
            .as_deref()
            .unwrap_or_else(|| self.status.canonical_reason().unwrap_or("Error"));

        let mut error_id: Option<String> = None;
        if self.report_policy == ReportPolicy::Report {
            error_id = Some(flow_like_types::create_id());
        }

        let mut response = (
            self.status,
            Json(ErrorEnvelope {
                error: ErrorBody {
                    code,
                    id: error_id.as_deref(),
                    message: public_message,
                    quota: self.quota.as_deref(),
                },
            }),
        )
            .into_response();

        if let Some(id) = error_id.as_deref() {
            if let Ok(v) = HeaderValue::from_str(id) {
                response.headers_mut().insert("x-error-id", v);
            }

            let report = ErrorReport {
                id: id.to_string(),
                status_code: self.status.as_u16(),
                public_code: code.to_string(),
                summary: self
                    .report_summary
                    .clone()
                    .unwrap_or_else(|| public_message.to_string()),
                details: self.report_details.clone(),
            };
            response.extensions_mut().insert(report);
        }

        response
    }
}

// Implement From for flow_like_types::Error
impl From<flow_like_types::Error> for ApiError {
    fn from(err: flow_like_types::Error) -> Self {
        if let Some(error) = Self::from_caller_error(&err) {
            return error;
        }
        tracing::error!("Internal error: {:?}", err);
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            None,
            ReportPolicy::Report,
        )
        .with_report(format!("{:?}", err), Some(err.to_string()))
    }
}

// Implement From for sea_orm::DbErr
impl From<sea_orm::DbErr> for ApiError {
    fn from(err: sea_orm::DbErr) -> Self {
        let conflict = crate::db::classify_db_err(&err);
        // A lost commit race is the engine asking for a retry, not a fault:
        // `State::transaction` retries it, and a caller outside that wrapper
        // gets a 409 the client may repeat instead of a reported 500. A lost
        // connection is likewise transient, but reads as 503 so clients back
        // off instead of hammering a pool that is reconnecting.
        let mut error = match conflict {
            Some(crate::db::DbConflict::ConnectionLost) if is_pool_exhaustion(&err) => {
                // Exhaustion is a capacity fault, not a transient hiccup:
                // report it and still tell clients to back off.
                tracing::error!("database pool exhausted: {err}");
                Self::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DATABASE_UNAVAILABLE",
                    Some("The database is busy; retry shortly.".to_owned()),
                    ReportPolicy::Report,
                )
                .with_report(format!("{:?}", err), Some(err.to_string()))
            }
            Some(crate::db::DbConflict::AmbiguousCommit) => commit_unknown(&err),
            Some(crate::db::DbConflict::ConnectionLost) => {
                tracing::warn!("database connection lost: {err}");
                Self::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DATABASE_UNAVAILABLE",
                    Some("The database connection was lost; retry shortly.".to_owned()),
                    ReportPolicy::Ignore,
                )
            }
            Some(kind) => {
                tracing::debug!(
                    conflict = kind.as_str(),
                    "database conflict surfaced to caller"
                );
                Self::new(
                    StatusCode::CONFLICT,
                    "DATABASE_CONFLICT",
                    Some("The request lost a race with a concurrent change; retry it.".to_owned()),
                    ReportPolicy::Ignore,
                )
            }
            None => {
                tracing::error!("Database error: {:?}", err);
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "DATABASE_ERROR",
                    None,
                    ReportPolicy::Report,
                )
                .with_report(format!("{:?}", err), Some(err.to_string()))
            }
        };
        error.db_conflict = conflict;
        error
    }
}

impl crate::db::AsDbConflict for ApiError {
    fn db_conflict(&self) -> Option<crate::db::DbConflict> {
        self.db_conflict
    }

    fn with_conflict(mut self, conflict: crate::db::DbConflict) -> Self {
        if conflict.is_ambiguous() {
            let details = self
                .report_details
                .take()
                .or_else(|| self.public_message.take());
            self = Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DATABASE_COMMIT_UNKNOWN",
                Some(COMMIT_UNKNOWN_MESSAGE.to_owned()),
                ReportPolicy::Report,
            )
            .with_report("commit outcome unknown", details);
        }
        self.db_conflict = Some(conflict);
        self
    }
}

const COMMIT_UNKNOWN_MESSAGE: &str =
    "The database did not confirm the commit; check the result before repeating this request.";

/// A commit whose outcome is unknown must never invite a blind retry.
fn commit_unknown(err: &sea_orm::DbErr) -> ApiError {
    tracing::error!("database commit outcome unknown: {err}");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "DATABASE_COMMIT_UNKNOWN",
        Some(COMMIT_UNKNOWN_MESSAGE.to_owned()),
        ReportPolicy::Report,
    )
    .with_report(format!("{:?}", err), Some(err.to_string()))
}

fn is_pool_exhaustion(err: &sea_orm::DbErr) -> bool {
    match err {
        sea_orm::DbErr::ConnectionAcquire(_) => true,
        sea_orm::DbErr::Conn(sea_orm::RuntimeErr::SqlxError(inner))
        | sea_orm::DbErr::Exec(sea_orm::RuntimeErr::SqlxError(inner))
        | sea_orm::DbErr::Query(sea_orm::RuntimeErr::SqlxError(inner)) => {
            matches!(inner.as_ref(), sea_orm::sqlx::Error::PoolTimedOut)
        }
        _ => false,
    }
}

// Implement From for common error types
impl From<std::io::Error> for ApiError {
    fn from(err: std::io::Error) -> Self {
        tracing::error!("IO error: {:?}", err);
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "IO_ERROR",
            None,
            ReportPolicy::Report,
        )
        .with_report(format!("{:?}", err), Some(err.to_string()))
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(err: serde_json::Error) -> Self {
        tracing::error!("JSON error: {:?}", err);
        // Parsing errors are typically user-caused. Keep message, do not persist.
        Self::bad_request(format!("JSON error: {}", err))
    }
}

impl From<std::num::ParseIntError> for ApiError {
    fn from(err: std::num::ParseIntError) -> Self {
        tracing::warn!("Parse error: {:?}", err);
        Self::bad_request(format!("Invalid number format: {}", err))
    }
}

impl From<flow_like_storage::object_store::Error> for ApiError {
    fn from(err: flow_like_storage::object_store::Error) -> Self {
        tracing::error!("Object store error: {:?}", err);
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "STORAGE_ERROR",
            None,
            ReportPolicy::Report,
        )
        .with_report(format!("{:?}", err), Some(err.to_string()))
    }
}

impl From<jsonwebtoken::errors::Error> for ApiError {
    fn from(err: jsonwebtoken::errors::Error) -> Self {
        tracing::warn!("JWT error: {:?}", err);
        Self::unauthorized(format!("JWT error: {}", err))
    }
}

impl From<flow_like_storage::lancedb::Error> for ApiError {
    fn from(err: flow_like_storage::lancedb::Error) -> Self {
        tracing::error!("LanceDB error: {:?}", err);
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "LANCEDB_ERROR",
            None,
            ReportPolicy::Report,
        )
        .with_report(format!("{:?}", err), Some(err.to_string()))
    }
}

impl From<sea_orm::TransactionError<ApiError>> for ApiError {
    fn from(err: sea_orm::TransactionError<ApiError>) -> Self {
        match err {
            sea_orm::TransactionError::Connection(db_err) => db_err.into(),
            sea_orm::TransactionError::Transaction(api_err) => api_err,
        }
    }
}

impl From<stripe::StripeError> for ApiError {
    fn from(err: stripe::StripeError) -> Self {
        tracing::error!("Stripe error: {:?}", err);
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "STRIPE_ERROR",
            None,
            ReportPolicy::Report,
        )
        .with_report(format!("{:?}", err), Some(err.to_string()))
    }
}

impl From<flow_like_storage::datafusion::error::DataFusionError> for ApiError {
    fn from(err: flow_like_storage::datafusion::error::DataFusionError) -> Self {
        tracing::error!("DataFusion error: {:?}", err);
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DATAFUSION_ERROR",
            None,
            ReportPolicy::Report,
        )
        .with_report(format!("{:?}", err), Some(err.to_string()))
    }
}

fn format_interval(secs: i64) -> String {
    let (value, unit) = match secs {
        s if s >= 86_400 && s % 86_400 == 0 => (s / 86_400, "day"),
        s if s >= 3_600 && s % 3_600 == 0 => (s / 3_600, "hour"),
        s if s >= 60 && s % 60 == 0 => (s / 60, "minute"),
        s => (s, "second"),
    };
    if value == 1 {
        unit.to_string()
    } else {
        format!("{value} {unit}s")
    }
}

impl std::error::Error for ApiError {}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.status, self.public_code.as_str())
    }
}

// Convenience macros for quick error creation
#[macro_export]
macro_rules! internal {
    ($($arg:tt)*) => { $crate::error::ApiError::internal(format!($($arg)*)) };
}

#[macro_export]
macro_rules! not_found {
    ($($arg:tt)*) => { $crate::error::ApiError::not_found(format!($($arg)*)) };
}

#[macro_export]
macro_rules! bad_request {
    ($($arg:tt)*) => { $crate::error::ApiError::bad_request(format!($($arg)*)) };
}

#[macro_export]
macro_rules! unauthorized {
    ($($arg:tt)*) => { $crate::error::ApiError::unauthorized(format!($($arg)*)) };
}

#[macro_export]
macro_rules! forbidden {
    ($($arg:tt)*) => { $crate::error::ApiError::forbidden(format!($($arg)*)) };
}

// Legacy type alias for backward compatibility during migration
pub type InternalError = ApiError;
pub type AuthorizationError = ApiError;

#[cfg(test)]
mod tests {
    use super::{ApiError, ReportPolicy};
    use axum::http::StatusCode;
    use flow_like::flow::board::Board;
    use flow_like_storage::object_store::{memory::InMemory, path::Path};
    use std::sync::Arc;

    #[test]
    fn scoped_budget_errors_identify_the_budget_and_admin_approval() {
        for scope in ["app", "bot", "bot_group"] {
            let error = ApiError::quota_exceeded(super::QuotaLimitDetails {
                resource: "hosted_ai_calls".into(),
                scope: scope.into(),
                payer_id: "owner".into(),
                plan: "enterprise_policy".into(),
                used: 10,
                reserved: 0,
                requested: 1,
                limit: 10,
                unit: "operations".into(),
                period_end: None,
                actions: vec!["contact_admin".into()],
                required_model_tier: None,
            });
            assert_eq!(error.status(), StatusCode::PAYMENT_REQUIRED);
            assert_eq!(error.public_code(), "PLAN_LIMIT_EXCEEDED");
            let message = error.public_message().unwrap();
            assert!(message.contains("monthly budget"));
            assert!(message.contains("enterprise administrator"));
            assert!(!message.contains("enterprise_policy"));
        }
    }

    #[tokio::test]
    async fn missing_board_is_an_unreported_not_found() {
        let error = Board::load_proto(
            Arc::new(InMemory::new()),
            &Path::from("apps/app"),
            "gone",
            None,
        )
        .await
        .unwrap_err();

        let missing = ApiError::from(error.context("serving a board sync"));
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(missing.public_code(), "NOT_FOUND");
        assert_eq!(missing.public_message(), Some("Board gone not found"));
        assert_eq!(missing.report_policy, ReportPolicy::Ignore);

        let unrelated = ApiError::from(flow_like_types::anyhow!("storage unavailable"));
        assert_eq!(unrelated.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(unrelated.report_policy, ReportPolicy::Report);
    }

    #[test]
    fn a_profile_without_a_runnable_model_asks_for_one_instead_of_reporting_a_fault() {
        use flow_like::profile::NoRunnableModel;

        let named = NoRunnableModel::Named {
            model_id: "local-model".to_string(),
        };
        for reason in [NoRunnableModel::InProfile, named] {
            let selection =
                || flow_like_types::Error::from(reason.clone()).context("resolving the chat model");
            for error in [
                ApiError::from(selection()),
                ApiError::internal_error(selection()),
            ] {
                assert_eq!(error.status(), StatusCode::BAD_REQUEST);
                assert_eq!(error.public_code(), "PROFILE_MODEL_REQUIRED");
                assert!(error.public_message().unwrap().contains("hosted model"));
                assert_eq!(error.report_policy, ReportPolicy::Ignore);
            }
        }
    }

    #[test]
    fn a_selected_model_found_nowhere_asks_for_another_instead_of_reporting_a_fault() {
        use flow_like::profile::NoRunnableModel;

        let missing =
            flow_like_types::anyhow!("Bit not found: gone").context(NoRunnableModel::Unknown {
                model_id: "gone".to_string(),
            });
        let error = ApiError::from(missing);
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(error.public_code(), "PROFILE_MODEL_REQUIRED");
        assert!(error.public_message().unwrap().contains("another model"));
        assert_eq!(error.report_policy, ReportPolicy::Ignore);
    }
}
