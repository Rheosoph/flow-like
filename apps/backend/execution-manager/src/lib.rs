//! Trusted supervision and egress enforcement, separate from tenant execution.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Mutex, mpsc};

pub mod config;
pub mod docker;
pub mod gateway;
pub mod kubernetes;
pub mod server;
pub mod settlement;
pub use config::CommonConfig;
pub use flow_like_types_contracts::dispatch::DispatchPayload as Dispatch;

pub const MAX_INPUT: usize = 8 * 1024 * 1024;
/// One NDJSON run event. Widget queries carry inline arguments; a 32 MiB
/// map-source response is ~42.7 MiB of base64.
pub const MAX_EVENT: usize = 48 * 1024 * 1024;
pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;
/// A viewer or slot stream that cannot accept one event within this window is
/// closed; the run continues.
pub const EVENT_STALL_TIMEOUT: Duration = Duration::from_secs(5);
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("No ready execution capacity")]
    NoCapacity,
    #[error("Execution supervision unavailable")]
    Unavailable,
    #[error("Execution cancelled or already assigned")]
    Cancelled,
    #[error("Execution interrupted: {0}")]
    Internal(String),
    /// The sandbox ended the run on purpose or lost it; the text is written
    /// for the user and names the run that exhausted shared memory.
    #[error("{0}")]
    Stopped(String),
}

impl Error {
    pub(crate) fn diagnostic_category(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid",
            Self::NoCapacity => "no_capacity",
            Self::Unavailable => "unavailable",
            Self::Cancelled => "cancelled",
            Self::Internal(_) => "internal",
            Self::Stopped(_) => "stopped",
        }
    }

    pub fn internal(error: impl std::fmt::Display) -> Self {
        Self::Internal(error.to_string())
    }
    pub fn invalid(error: impl std::fmt::Display) -> Self {
        Self::Invalid(error.to_string())
    }
}

/// A free permit, or the first one released before `deadline`.
pub(crate) async fn acquire_until(
    capacity: &Arc<tokio::sync::Semaphore>,
    deadline: tokio::time::Instant,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    match capacity.clone().try_acquire_owned() {
        Ok(permit) => Some(permit),
        Err(tokio::sync::TryAcquireError::NoPermits) if tokio::time::Instant::now() < deadline => {
            tokio::time::timeout_at(deadline, capacity.clone().acquire_owned())
                .await
                .ok()?
                .ok()
        }
        Err(_) => None,
    }
}

pub(crate) fn diagnostic_run_id(run_id: &str) -> &str {
    if config::safe_id(run_id) {
        run_id
    } else {
        "invalid"
    }
}

macro_rules! internal_error {
    ($($ty:ty),+ $(,)?) => {$(impl From<$ty> for Error {
        fn from(error: $ty) -> Self { Self::internal(error) }
    })+};
}
internal_error!(
    std::io::Error,
    serde_json::Error,
    reqwest::Error,
    redis::RedisError,
    rusqlite::Error,
    hyper::Error,
    axum::http::Error,
    tokio::task::JoinError,
    tokio::time::error::Elapsed,
    url::ParseError
);

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Mode {
    #[serde(rename = "callback")]
    Callback,
    #[serde(rename = "callback-queued")]
    CallbackQueued,
    #[serde(rename = "stream")]
    Stream,
}
impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Callback => "callback",
            Self::CallbackQueued => "callback-queued",
            Self::Stream => "stream",
        }
    }
}

/// A slow or disconnected viewer cannot retain execution capacity indefinitely.
/// Once delivery stalls, close that stream and let the accepted run continue.
#[derive(Clone, Default)]
pub struct EventSink(Arc<Mutex<Option<mpsc::Sender<Value>>>>);
impl EventSink {
    pub fn new(sender: mpsc::Sender<Value>) -> Self {
        Self(Arc::new(Mutex::new(Some(sender))))
    }
    pub async fn send(&self, event: Value) {
        let mut sender = self.0.lock().await;
        if let Some(channel) = sender.as_ref()
            && !matches!(
                tokio::time::timeout(EVENT_STALL_TIMEOUT, channel.send(event)).await,
                Ok(Ok(()))
            )
        {
            *sender = None;
        }
    }
}

#[async_trait]
pub trait Reservation: Send {
    async fn execute(
        self: Box<Self>,
        payload: Dispatch,
        mode: Mode,
        events: EventSink,
    ) -> Result<Value>;
}

#[async_trait]
pub trait Backend: Send + Sync {
    fn ready(&self) -> bool;
    fn metrics(&self) -> String;
    async fn prepare(self: Arc<Self>) -> Result<()>;
    async fn reserve(&self, payload: &Dispatch) -> Result<Box<dyn Reservation>>;
    async fn cancel(&self, run_id: &str) -> Result<Value>;
    async fn shutdown(&self) -> Result<()>;
}
