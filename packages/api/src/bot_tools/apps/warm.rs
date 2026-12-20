//! Warm-ups for an app call the model is still writing: an executor environment for the run's
//! payer and, once the call is complete, the compiled board and storage credentials its run
//! reads. Each passes the access checks of the real call first and skips silently where one
//! fails. None records a run, stores the payload, holds quota or charges anyone.

use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use flow_like::flow::event::Event;
use flow_like_bot_tools::warm::WarmLedger;
use flow_like_types::tokio;
use serde_json::Value;

use super::{AppTools, CALL_APP_CHAT, CALL_APP_EVENT, failed, is_mcp, text};
use crate::{
    bot_flow::{BotFlowRun, credential_target},
    bot_tools::scope::candidate_apps,
    credentials::CredentialsAccess,
    execution::{compiled_artifacts::ensure_compiled_artifact, try_resolve_wasm_packages},
    permission::role_permission::RolePermissions,
    routes::app::events::{
        db::{get_event_from_db_opt, is_listed_event_type},
        ensure_connected_app_direct_event_allowed, ensure_source_execution_allowed,
    },
    state::AppState,
};

const EXECUTOR_WARM_LIMIT: Duration = Duration::from_secs(10);
const EXECUTOR_WARM_COOLDOWN: Duration = Duration::from_secs(120);
const CALL_WARM_LIMIT: Duration = Duration::from_secs(30);
const CALL_WARM_COOLDOWN: Duration = Duration::from_secs(60);

static EXECUTOR_WARMS: LazyLock<WarmLedger> =
    LazyLock::new(|| WarmLedger::new(EXECUTOR_WARM_COOLDOWN));
static CALL_WARMS: LazyLock<WarmLedger> = LazyLock::new(|| WarmLedger::new(CALL_WARM_COOLDOWN));

/// Starts an executor environment for runs paid by `owner` through the dispatcher's warm path,
/// which starts no run. One per owner every two minutes; `false` when none was started.
pub(crate) fn warm_executor(state: &AppState, owner: &str) -> bool {
    if owner.is_empty() {
        return false;
    }
    let (state, payer) = (state.clone(), owner.to_string());
    EXECUTOR_WARMS.spawn(
        &format!("executor:{owner}"),
        EXECUTOR_WARM_LIMIT,
        async move { state.dispatcher.warm_executors(&payer, 1).await },
    )
}

fn runs_an_event(tool: &str) -> bool {
    tool == CALL_APP_EVENT || tool == CALL_APP_CHAT
}

impl AppTools {
    fn reaches_an_app(&self) -> bool {
        self.bot
            .workspace_app_id
            .as_deref()
            .is_some_and(|workspace| self.bot.allows_app(workspace))
            || !candidate_apps(&self.bot).is_empty()
    }

    /// Wakes an executor for `owner`, who pays the bot's runs, once the model names an app call.
    /// Which app it runs is not known yet, so only a bot that reaches an app gets one.
    pub(crate) fn prewarm(&self, owner: &str, tool: &str) -> bool {
        runs_an_event(tool) && self.reaches_an_app() && warm_executor(&self.state, owner)
    }

    /// Readies the run of a complete `call_app_event` or `call_app_chat` the bot may make. One
    /// warm-up per bot, app and event a minute; `false` when none was started.
    pub(crate) fn prewarm_call(self: &Arc<Self>, tool: &str, args: &Value) -> bool {
        if !runs_an_event(tool) {
            return false;
        }
        let Ok(app_id) = self.app_id(args) else {
            return false;
        };
        let event_id = text(args, "event_id");
        if tool == CALL_APP_EVENT && event_id.is_none() {
            return false;
        }
        let key = format!(
            "call:{}:{app_id}:{}",
            self.principal.bot_id,
            event_id.unwrap_or("chat")
        );
        let (tools, app_id, event_id) = (
            self.clone(),
            app_id.to_string(),
            event_id.map(str::to_string),
        );
        let chat = tool == CALL_APP_CHAT;
        CALL_WARMS.spawn(&key, CALL_WARM_LIMIT, async move {
            if let Err(error) = tools.warm_run(&app_id, event_id.as_deref(), chat).await {
                tracing::debug!(app_id, event_id, %error, "App call warm-up skipped");
            }
        })
    }

    async fn warm_run(
        &self,
        app_id: &str,
        event_id: Option<&str>,
        chat: bool,
    ) -> Result<(), String> {
        let user = self.user();
        let permission = user
            .app_permission(app_id, &self.state)
            .await
            .map_err(failed)?;
        if !permission.has_permission(RolePermissions::ExecuteEvents) {
            return Err("the bot may not run this app's events".to_string());
        }
        let event = self.runnable_event(app_id, event_id, chat).await?;
        ensure_source_execution_allowed(&event).map_err(failed)?;
        ensure_connected_app_direct_event_allowed(&user, &event.event_type, event.active)
            .map_err(failed)?;
        let bot_run = BotFlowRun::admit_event(&user, app_id, &self.state, &event.id, false)
            .await
            .map_err(failed)?;
        let payer = permission
            .run_user_id()
            .map_err(|error| error.to_string())?;
        warm_executor(&self.state, &payer);
        let (credential_sub, mode) =
            credential_target(bot_run.as_ref(), &payer, CredentialsAccess::ServerExecute);
        let artifact = async {
            let packages = try_resolve_wasm_packages(&self.state, app_id)
                .await
                .map_err(|error| error.to_string())?;
            ensure_compiled_artifact(
                &self.state,
                app_id,
                &event.board_id,
                event.board_version,
                None,
                packages.as_ref(),
            )
            .await
            .map(drop)
            .map_err(|error| format!("{error:#}"))
        };
        let credentials = async {
            self.state
                .scoped_credentials(&credential_sub, app_id, mode)
                .await
                .map(drop)
                .map_err(|error| format!("{error:#}"))
        };
        let (artifact, credentials) = tokio::join!(artifact, credentials);
        artifact.and(credentials)
    }

    /// The event the real call would run, when it would run one on the executor: active, of the
    /// kind the tool runs, and owning no Page.
    async fn runnable_event(
        &self,
        app_id: &str,
        event_id: Option<&str>,
        chat: bool,
    ) -> Result<Event, String> {
        let event = match event_id {
            Some(event_id) => get_event_from_db_opt(&self.state.db, event_id, app_id)
                .await
                .map_err(|error| error.to_string())?
                .filter(|event| is_listed_event_type(&event.event_type)),
            None => self
                .events(app_id)
                .await?
                .into_iter()
                .find(|event| event.event_type == "simple_chat"),
        }
        .ok_or("no such event")?;
        let runnable = event.active
            && (event.event_type == "simple_chat") == chat
            && !is_mcp(&event)
            && event.default_page_id.is_none();
        runnable
            .then_some(event)
            .ok_or_else(|| "the call would not run this event on the executor".to_string())
    }
}
