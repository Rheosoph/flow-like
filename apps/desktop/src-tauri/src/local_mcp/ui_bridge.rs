//! Requests the main window answers, for operations whose keys or logic live only in the webview
//! (device management over the end-to-end encrypted tunnel). The window acknowledges a request at
//! once and answers when done, so a closed window fails fast instead of waiting out the deadline.

use dashmap::DashMap;
use serde_json::{Value, json};
use std::{
    sync::LazyLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::AppHandle;
use tokio::sync::oneshot;

pub(crate) const UI_REQUEST_EVENT: &str = "local-mcp://ui-request";
pub(crate) const PROFILES_CHANGED_EVENT: &str = "local-mcp://profiles-changed";
const ACK_TIMEOUT: Duration = Duration::from_secs(5);

struct Pending {
    ack: Option<oneshot::Sender<()>>,
    done: Option<oneshot::Sender<Result<Value, String>>>,
}

static PENDING: LazyLock<DashMap<String, Pending>> = LazyLock::new(DashMap::new);

struct Forget(String);

impl Drop for Forget {
    fn drop(&mut self) {
        PENDING.remove(&self.0);
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default()
}

/// Asks the main window to run `operation` and waits up to `timeout` for its answer.
pub(crate) async fn call(
    app: &AppHandle,
    operation: &str,
    args: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let request_id = flow_like_types::create_id();
    let (ack, acked) = oneshot::channel();
    let (done, answered) = oneshot::channel();
    PENDING.insert(
        request_id.clone(),
        Pending {
            ack: Some(ack),
            done: Some(done),
        },
    );
    let _forget = Forget(request_id.clone());
    crate::utils::emit_to_ui(
        app,
        UI_REQUEST_EVENT,
        json!({
            "requestId": request_id,
            "operation": operation,
            "args": args,
            "deadlineAtMs": now_ms() + timeout.as_millis(),
        }),
    );
    if tokio::time::timeout(ACK_TIMEOUT, acked).await.is_err() {
        return Err(format!(
            "'{operation}' runs in the Flow-Like window, and no window answered. Open the Flow-Like desktop app's main window and retry."
        ));
    }
    match tokio::time::timeout(timeout, answered).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(_)) => Err(format!("The Flow-Like window dropped '{operation}'.")),
        Err(_) => Err(format!(
            "The Flow-Like window did not finish '{operation}' within {} seconds.",
            timeout.as_secs()
        )),
    }
}

/// Tells open windows that profile data changed on this device, so they refetch it and push it
/// to the hub with their profile sync.
pub(crate) fn profiles_changed(app: &AppHandle) {
    crate::utils::emit_to_ui(app, PROFILES_CHANGED_EVENT, json!({}));
}

/// [`profiles_changed`] after a profile was deleted, so the window also drops what it keeps of
/// that profile itself (shortcuts, the unsaved settings draft).
pub(crate) fn profile_deleted(app: &AppHandle, profile_id: &str, hub: &str) {
    crate::utils::emit_to_ui(
        app,
        PROFILES_CHANGED_EVENT,
        json!({ "deleted": { "id": profile_id, "hub": hub } }),
    );
}

pub(crate) fn acknowledge(request_id: &str) -> bool {
    PENDING
        .get_mut(request_id)
        .and_then(|mut pending| pending.ack.take())
        .is_some_and(|ack| ack.send(()).is_ok())
}

pub(crate) fn answer(request_id: &str, answer: Result<Value, String>) -> bool {
    PENDING
        .get_mut(request_id)
        .and_then(|mut pending| {
            if let Some(ack) = pending.ack.take() {
                let _ = ack.send(());
            }
            pending.done.take()
        })
        .is_some_and(|done| done.send(answer).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn answers_reach_only_their_own_pending_request() {
        let (ack, acked) = oneshot::channel();
        let (done, answered) = oneshot::channel();
        PENDING.insert(
            "known".into(),
            Pending {
                ack: Some(ack),
                done: Some(done),
            },
        );
        assert!(!answer("unknown", Ok(json!(1))));
        assert!(acknowledge("known"));
        assert!(!acknowledge("known"));
        assert!(answer("known", Ok(json!({"ok": true}))));
        assert!(acked.await.is_ok());
        assert_eq!(answered.await.unwrap(), Ok(json!({"ok": true})));
        assert!(!answer("known", Ok(json!(2))));
        PENDING.remove("known");
    }
}
