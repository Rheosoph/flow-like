//! Warm-up for an app call the model finished writing: the compiled board its run on this device
//! will read, loaded into the run template cache after the call's own access checks. Nothing runs
//! and nothing is shown to the model; a check that fails skips the warm-up.

use std::{sync::LazyLock, time::Duration};

use flow_like::flow::event::{Event, EventExecutionMode};
use flow_like_bot_tools::warm::WarmLedger;
use serde_json::Value;
use tauri::AppHandle;

use super::{NativePlatformSession, app_events, err, string};
use crate::{
    functions::{
        ai::{frontend_tool_bridge::FrontendToolContext, native_bot_tools::bot_app_refusal},
        flow::run,
    },
    state::TauriFlowLikeState,
};

const WARM_LIMIT: Duration = Duration::from_secs(30);
const WARM_COOLDOWN: Duration = Duration::from_secs(60);

static WARMS: LazyLock<WarmLedger> = LazyLock::new(|| WarmLedger::new(WARM_COOLDOWN));

/// Readies the local run of a complete `call_app_event` or `call_app_chat`. Detached; one
/// warm-up per bot, app and event a minute. `false` when none was started.
pub(crate) fn prewarm_call(
    app: &AppHandle,
    context: Option<&FrontendToolContext>,
    tool: &str,
    args: &Value,
) -> bool {
    let chat = match tool {
        "call_app_event" => false,
        "call_app_chat" => true,
        _ => return false,
    };
    let event_id = string(args, "event_id", "eventId");
    if !chat && event_id.is_none() {
        return false;
    }
    let bot = context
        .and_then(|context| context.bot.as_ref())
        .map(|runtime| runtime.context.as_ref());
    let Some(app_id) =
        string(args, "app_id", "appId").or_else(|| context.and_then(|c| c.app_id.as_deref()))
    else {
        return false;
    };
    if bot.is_some_and(|bot| !bot.allows_app(app_id)) {
        return false;
    }
    let key = format!(
        "{}:{app_id}:{}",
        bot.map_or("", |bot| bot.bot_id.as_str()),
        event_id.unwrap_or("chat")
    );
    let (app, context, tool, args) = (
        app.clone(),
        context.cloned(),
        tool.to_string(),
        args.clone(),
    );
    WARMS.spawn(&key, WARM_LIMIT, async move {
        if let Err(error) = warm(&app, context.as_ref(), &tool, &args, chat).await {
            tracing::debug!(tool, %error, "App call warm-up skipped");
        }
    })
}

async fn warm(
    app: &AppHandle,
    context: Option<&FrontendToolContext>,
    tool: &str,
    args: &Value,
    chat: bool,
) -> Result<(), String> {
    let session = NativePlatformSession::new(app, context).await?;
    let app_id = session.app_id(args)?;
    if context.is_some_and(|context| context.bot.is_some())
        && bot_app_refusal(app, tool, args).await.is_some()
    {
        return Err("the app refuses bots".into());
    }
    let event_id = string(args, "event_id", "eventId");
    let event = app_events(&session, &app_id)
        .await?
        .into_iter()
        .find(|event| {
            (event["event_type"] == "simple_chat") == chat
                && event_id.map_or(event["active"].as_bool() == Some(true), |id| {
                    event["id"] == id
                })
        })
        .ok_or("no such event")?;
    let event: Event = serde_json::from_value(event).map_err(err)?;
    let runs_here = event.active
        && !event.event_type.trim().eq_ignore_ascii_case("mcp")
        && event.execution_mode != EventExecutionMode::Remote;
    if !runs_here {
        return Err("the call would not run this event on this device".into());
    }
    let state = TauriFlowLikeState::construct(app).await.map_err(err)?;
    run::resolve_page_baseline(&state, &app_id, &event.board_id, event.board_version)
        .await
        .map(drop)
        .map_err(|error| format!("{error:#}"))
}
