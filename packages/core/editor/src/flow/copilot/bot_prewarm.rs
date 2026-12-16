//! Pre-warms the prompt cache of a bot conversation when a person starts speaking or typing.

use super::bot_run::BotRunContext;
use flow_like_model_provider::{
    cost_meter::CostMeter,
    llm::prompt_cache::{PrewarmOutcome, prewarm_conversation},
};

/// What a pre-warm cost: the outcome with its token counts, and the price the provider stated.
pub struct BotPrewarm {
    pub outcome: PrewarmOutcome,
    pub cost: Option<f64>,
}

/// Writes the conversation's cached prefix again when its last request is older than the cache
/// lives. The request runs in the caller's task, so the caller's usage record can bill it.
/// `conversation_key` is the key the bot's turns run under, as `host_tools.conversation_key()`.
pub async fn prewarm_bot_conversation(
    bot: &BotRunContext,
    profile_id: &str,
    conversation_key: &str,
) -> Option<BotPrewarm> {
    let identity = bot.ranking_conversation(profile_id, conversation_key)?;
    let meter = CostMeter::default();
    let outcome = meter.measure(prewarm_conversation(&identity)).await;
    Some(BotPrewarm {
        outcome,
        cost: meter.take(),
    })
}
