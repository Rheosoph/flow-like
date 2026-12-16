//! The run's triage asked with a room's participation decision, so a room turn makes one decision
//! call instead of two.

use crate::host::{CODE_SETUP, RunError, TurnJob, TurnRunner};
use flow_like::flow::copilot::{
    BotRunContext,
    decision::{self, Decision, Triage, TriageOffer},
};
use flow_like::flow_like_model_provider::systemone::SystemOneRequest;
use flow_like_types::bot_skill::SkillIndexEntry;

/// The conversation the run keeps its skill ranking for, as the core run names it.
fn ranking_conversation(bot: &BotRunContext, profile_id: &str) -> Option<String> {
    bot.host_tools
        .conversation_key()
        .and_then(|key| bot.ranking_conversation(profile_id, key))
}

/// What the run's own triage would ask of `bot`; `None` when the run would not triage.
pub fn offer(bot: &BotRunContext, profile_id: &str) -> Option<TriageOffer> {
    bot.triages_turn()
        .then(|| bot.triage_offer(ranking_conversation(bot, profile_id).as_deref()))
}

/// `triage` when it answers what the run's own triage would ask of `bot`, with its skill ranking
/// moved into `bot`. `None` leaves the run to triage itself, as when the host's view of the bot
/// differed from the run's.
pub fn accept(bot: &mut BotRunContext, profile_id: &str, triage: Option<Triage>) -> Option<Triage> {
    let mut triage = triage?;
    let asked = offer(bot, profile_id)?;
    match triage.skills.take() {
        None if asked.skills.is_empty() => {}
        Some(ranked) if !asked.skills.is_empty() && same_skills(&ranked, &asked.skills) => {
            bot.skills = ranked;
            bot.skills_ranked = true;
        }
        _ => return None,
    }
    Some(triage)
}

fn same_skills(ranked: &[SkillIndexEntry], asked: &[SkillIndexEntry]) -> bool {
    let mut ranked = ranked.to_vec();
    ranked.sort();
    let mut asked = asked.to_vec();
    asked.sort();
    ranked == asked
}

/// The participation decision, with `offer` the run's triage in the same model call. A provider
/// validates the whole answer, so a combined call that fails is asked again without the triage
/// and the run triages itself.
pub async fn decide<R: TurnRunner + ?Sized>(
    runner: &R,
    job: &TurnJob,
    request: &SystemOneRequest,
    offer: Option<&TriageOffer>,
) -> Result<(Decision, Option<Triage>), RunError> {
    let Some((triaged, offer)) = offer.and_then(|offer| with_triage(request, offer, &job.bot_id))
    else {
        return undecided(runner, job, request).await;
    };
    match runner.classify(job, &triaged).await {
        Ok(Some(response)) => {
            let decided =
                decision::parse(&triaged, &response).map_err(|error| RunError::Failed {
                    code: CODE_SETUP.into(),
                    message: error.to_string(),
                })?;
            let triage = decision::parse_triage(&triaged, &response, offer, &job.prompt);
            Ok((decided, Some(triage)))
        }
        Ok(None) => undecided(runner, job, request).await,
        Err(RunError::SessionChanged) => Err(RunError::SessionChanged),
        Err(error) => {
            tracing::warn!(
                ?error,
                bot_id = job.bot_id,
                "The participation decision is asked again without the turn's triage"
            );
            undecided(runner, job, request).await
        }
    }
}

/// A timed [`decide`] as the decision and the triage the run takes.
pub fn split<E>(
    decided: Result<Result<(Decision, Option<Triage>), RunError>, E>,
) -> (Result<Result<Decision, RunError>, E>, Option<Triage>) {
    match decided {
        Ok(Ok((decision, triage))) => (Ok(Ok(decision)), triage),
        Ok(Err(error)) => (Ok(Err(error)), None),
        Err(elapsed) => (Err(elapsed), None),
    }
}

async fn undecided<R: TurnRunner + ?Sized>(
    runner: &R,
    job: &TurnJob,
    request: &SystemOneRequest,
) -> Result<(Decision, Option<Triage>), RunError> {
    runner
        .decide(job, request)
        .await
        .map(|decided| (decided, None))
}

/// The participation request with the triage's questions added; `None` when they cannot be
/// asked.
fn with_triage<'a>(
    request: &SystemOneRequest,
    offer: &'a TriageOffer,
    bot_id: &str,
) -> Option<(SystemOneRequest, &'a TriageOffer)> {
    let mut triaged = request.clone();
    match decision::add_triage(&mut triaged, offer) {
        Ok(()) => Some((triaged, offer)),
        Err(error) => {
            tracing::warn!(%error, bot_id, "The participation decision runs without the turn's triage");
            None
        }
    }
}

#[cfg(test)]
#[path = "triage_tests.rs"]
mod tests;
