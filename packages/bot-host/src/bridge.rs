//! The tool bridge of a headless turn that runs the bot-tools in this process: a call that asks
//! the owner clears the turn's [`ApprovalGate`] (a standing grant, or it joins the turn's card),
//! a call that changes anything ends the turn's retries, and a stopped turn reads as cancelled. A
//! parked turn is not cancelled: calls already running finish, so their outcomes stay known.

use crate::{gate::ApprovalGate, hub::TurnHub};
use async_trait::async_trait;
use flow_like::flow::copilot::{
    AppOutput, BotToolHost, HostTools, REPLY_OUTPUT_FIELD, find_bot_tool_spec,
    platform::{Clearance, PlatformToolBridge},
    tool_authorization::{AuthorizationInference, DECISION_TIMEOUT, GatedCall},
    tool_grants::permits_authorization_inference,
    tool_outcome_output,
    tool_spec::{MEMORY_STORE_TOOL, ToolEffect, resolve_tool_approval},
};
use flow_like_bot_tools::{ToolEnv, code::CODE_RUN, warm::WarmLedger};
use flow_like_types::tool_grant::AUTO_APPROVE_TOOL;
use serde_json::{Value, json};
use std::{
    future::Future,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const MEMORY_WRITE_TOOLS: [&str; 3] = [MEMORY_STORE_TOOL, "memory_store", "memory_save"];
const SURFACE_DRAIN_LIMIT: Duration = Duration::from_secs(5);

static AUTHORIZATIONS: LazyLock<WarmLedger> = LazyLock::new(|| WarmLedger::new(DECISION_TIMEOUT));

/// Runs `prefetch`, a host's way to its gate's inferred authorization of one call, detached: once
/// per `key` at a time and within the decision timeout. `false` when it was not started.
pub fn spawn_authorization_prefetch(
    key: &str,
    prefetch: impl Future<Output = ()> + Send + 'static,
) -> bool {
    AUTHORIZATIONS.spawn(key, DECISION_TIMEOUT, prefetch)
}

/// Asks `gate`'s inference about `call` before the call reaches the gate, so the gate's own
/// inference reuses the verdict. Only when nothing the bot holds could answer it: no grant, token
/// or run allowance for the tool. A verdict grants nothing.
pub async fn prefetch_authorization(gate: &ApprovalGate, call: &GatedCall) {
    if !permits_authorization_inference(&call.tool, &call.args) {
        return;
    }
    match gate.grants().list().await {
        Ok(keys)
            if keys
                .iter()
                .all(|key| key.tool != call.tool && key.tool != AUTO_APPROVE_TOOL) =>
        {
            gate.prefetch(std::slice::from_ref(call)).await;
        }
        Ok(_) => {}
        Err(error) => {
            tracing::debug!(
                %error,
                tool = call.tool,
                "Authorization not prefetched: grants unreadable"
            );
        }
    }
}

/// Builds the tool environment of one call; the flag says the owner allowed documents above the
/// cost limits for it.
pub type EnvFactory = Arc<dyn Fn(bool) -> Arc<dyn ToolEnv> + Send + Sync>;

pub struct ToolEnvBridge {
    env: EnvFactory,
    host_tools: HostTools,
    gate: Arc<ApprovalGate>,
    mutating: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    hub_apps: Option<HubApps>,
}

/// Where a turn's hosted app tools run: the hub, as the bot.
struct HubApps {
    hub: Arc<dyn TurnHub>,
    bot_id: String,
    turn_id: String,
}

fn refusal(tool: &str, code: &str, message: &str) -> String {
    json!({ "status": "error", "tool": tool, "code": code, "retryable": false, "message": message })
        .to_string()
}

fn is_hosted_app_tool(tool: &str) -> bool {
    BotToolHost::Hosted.runs(tool) && !BotToolHost::CoreOnly.runs(tool)
}

fn changes_something(tool: &str) -> bool {
    MEMORY_WRITE_TOOLS.contains(&tool)
        || find_bot_tool_spec(tool)
            .is_some_and(|spec| spec.approval.effect() != ToolEffect::ReadOnly)
}

fn drives_a_surface(tool: &str) -> bool {
    tool.starts_with("browser_") || tool.starts_with("computer_")
}

impl ToolEnvBridge {
    pub fn new(
        env: EnvFactory,
        host_tools: HostTools,
        gate: Arc<ApprovalGate>,
        mutating: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
    ) -> Self {
        Self {
            env,
            host_tools,
            gate,
            mutating,
            stopped,
            hub_apps: None,
        }
    }

    pub fn with_hub_apps(mut self, hub: Arc<dyn TurnHub>, bot_id: &str, turn_id: &str) -> Self {
        self.hub_apps = Some(HubApps {
            hub,
            bot_id: bot_id.to_owned(),
            turn_id: turn_id.to_owned(),
        });
        self
    }

    async fn run_on_hub(&self, apps: &HubApps, tool: &str, args: Value) -> String {
        match apps
            .hub
            .app_tool(&apps.bot_id, &apps.turn_id, tool, args)
            .await
        {
            Ok(output) => self.kept_reply_output(output),
            Err(failure) => refusal(
                tool,
                "bot_tool_hub_failed",
                &format!("The hub could not run '{tool}' for this turn: {failure}"),
            ),
        }
    }

    /// Hands what the app run showed to the turn's reply and keeps it out of the model's result.
    fn kept_reply_output(&self, output: String) -> String {
        let Ok(Value::Object(mut result)) = serde_json::from_str::<Value>(&output) else {
            return output;
        };
        let Some(shown) = result.remove(REPLY_OUTPUT_FIELD) else {
            return output;
        };
        if let Some(reply) = self.host_tools.reply_files() {
            for item in serde_json::from_value::<Vec<AppOutput>>(shown).unwrap_or_default() {
                reply.push_app_output(item);
            }
        }
        Value::Object(result).to_string()
    }

    async fn run_allowed(&self, tool: &str, args: Value) -> String {
        let expensive = self.gate.expensive_documents_allowed(tool, &args).await;
        let env = (self.env)(expensive);
        let output =
            tool_outcome_output(&flow_like_bot_tools::run(tool, args.clone(), env.as_ref()).await);
        match serde_json::from_str::<Value>(&output) {
            Ok(value) if !expensive => self.gate.park_for_cost(tool, &args, value).to_string(),
            _ => output,
        }
    }

    /// Loads the code sandbox for a `code_run` this host runs; every other tool stays cold here.
    fn prewarm_code(&self, tool: &str, arguments: Option<&Value>) {
        if tool == CODE_RUN
            && self.host_tools.runs(CODE_RUN)
            && !self.stopped.load(Ordering::SeqCst)
        {
            flow_like_bot_tools::code::prewarm((self.env)(false).sandbox(), arguments);
        }
    }

    /// What the gate asks the owner about a call this host runs, under the rule [`Self::call`]
    /// applies; `None` when the call asks nothing.
    fn asking(&self, tool: &str, arguments: &Value) -> Option<String> {
        let runs_here =
            (self.hub_apps.is_some() && is_hosted_app_tool(tool)) || self.host_tools.runs(tool);
        let spec = find_bot_tool_spec(tool).filter(|_| runs_here)?;
        let approval = resolve_tool_approval(&spec, arguments);
        (approval.kind != "none").then_some(approval.description)
    }
}

#[async_trait]
impl PlatformToolBridge for ToolEnvBridge {
    async fn call(&self, tool_name: &str, arguments: Value) -> String {
        let hub_app = self
            .hub_apps
            .as_ref()
            .filter(|_| is_hosted_app_tool(tool_name));
        if hub_app.is_none() && !self.host_tools.runs(tool_name) {
            if changes_something(tool_name) {
                self.mutating.store(true, Ordering::SeqCst);
            }
            return refusal(
                tool_name,
                "bot_tool_unavailable_headless",
                "This host does not run this tool while the bot answers on its own.",
            );
        }
        let Some(spec) = find_bot_tool_spec(tool_name) else {
            return refusal(
                tool_name,
                "bot_tool_unknown",
                "This tool has no spec on this host, so its approval cannot be checked and it is not run.",
            );
        };
        let approval = resolve_tool_approval(&spec, &arguments);
        if approval.kind != "none"
            && let Err(refused) = self
                .gate
                .clear(tool_name, &arguments, None, &approval.description)
                .await
        {
            return refused.to_string();
        }
        if let Some(apps) = hub_app {
            if changes_something(tool_name) {
                self.mutating.store(true, Ordering::SeqCst);
            }
            return self.run_on_hub(apps, tool_name, arguments).await;
        }
        if flow_like_bot_tools::spec(tool_name).is_some_and(|spec| spec.mutating) {
            self.mutating.store(true, Ordering::SeqCst);
        }
        self.run_allowed(tool_name, arguments).await
    }

    /// The gate's answer under the rule [`Self::call`] applies; a call this host refuses before
    /// any approval needs no question.
    async fn clearance(&self, tool_name: &str, arguments: &Value) -> Clearance {
        let Some(description) = self.asking(tool_name, arguments) else {
            return Clearance::Clear;
        };
        self.gate
            .clearance(tool_name, arguments, None, &description)
            .await
    }

    async fn is_cancelled(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    async fn bot_secret(&self, name: &str) -> Option<String> {
        (self.env)(false).secret(name).await.ok().flatten()
    }

    async fn prewarm(&self, tool_name: &str) {
        self.prewarm_code(tool_name, None);
    }

    /// Warms what the call runs on and starts the gate's inferred authorization of a call that
    /// asks the owner, so its verdict waits at the gate.
    async fn prewarm_call(&self, tool_name: &str, arguments: &Value) {
        self.prewarm_code(tool_name, Some(arguments));
        if !self.stopped.load(Ordering::SeqCst)
            && let Some(description) = self.asking(tool_name, arguments)
        {
            let call = GatedCall::new(tool_name, arguments, None, &description);
            let gate = self.gate.clone();
            spawn_authorization_prefetch(
                &format!("{}:{}", gate.turn_id(), call.key()),
                async move { prefetch_authorization(&gate, &call).await },
            );
        }
    }

    async fn side_by_side_reads(&self, tool_name: &str, arguments: &Value) -> usize {
        match self
            .hub_apps
            .as_ref()
            .filter(|_| is_hosted_app_tool(tool_name))
        {
            Some(apps) => {
                apps.hub
                    .app_side_by_side(&apps.bot_id, &apps.turn_id, tool_name, arguments)
                    .await
            }
            None => 1,
        }
    }

    /// What the bot's browser and computer did since the last round, read through an env of the
    /// turn's factory: the same sessions, browser and computer its calls use.
    async fn drain_surface_events(&self) -> Vec<String> {
        if !self.host_tools.names().any(drives_a_surface) {
            return Vec::new();
        }
        let env = (self.env)(false);
        tokio::time::timeout(
            SURFACE_DRAIN_LIMIT,
            flow_like_bot_tools::browser::drain_surface_events(env.as_ref()),
        )
        .await
        .unwrap_or_else(|_| {
            tracing::debug!("The bot's surface changes were not read in time");
            Vec::new()
        })
    }
}

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod surface_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like::flow::copilot::linked_tool_names;

    #[test]
    fn every_linked_tool_has_a_spec_so_the_approval_check_never_skips() {
        for name in linked_tool_names() {
            assert!(
                find_bot_tool_spec(name).is_some(),
                "{name} is linked but has no core spec"
            );
        }
    }
}
