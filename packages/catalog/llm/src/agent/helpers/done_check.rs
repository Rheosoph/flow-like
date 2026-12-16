//! The agent's side of the early done check: when to ask, what the decision model sees, and which
//! model answers. The question and the hold live in `flow_like_model_provider::step_done`.

use std::{sync::Arc, time::Duration};

use flow_like::{
    flow::execution::{LogLevel, context::ExecutionContext},
    models::device::Interaction,
    state::FlowLikeState,
};
use flow_like_model_provider::{
    step_done,
    systemone::{SystemOneModelLogic, SystemOneRequest},
};
use rig::message::{AssistantContent, Message, MimeType, UserContent};

use super::{model_round::StreamedRound, tool_images::ToolCallOutcome};

const RESOLVE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_TASK_CHARS: usize = 4_000;

pub use step_done::verified_text;

/// The threshold when the check is on: no threshold, or one outside 0 to 1, switches it off.
pub fn threshold(setting: Option<f64>) -> Option<f64> {
    setting.filter(|threshold| (0.0..=1.0).contains(threshold))
}

/// Whether a finished round asks for tool calls; a round that does not is the model's answer.
pub fn round_acts(round: &flow_like_types::Result<StreamedRound>) -> bool {
    round.as_ref().is_ok_and(|round| {
        round
            .contents
            .iter()
            .any(|content| matches!(content, AssistantContent::ToolCall(_)))
    })
}

/// The text of the user's request, which is what the task is judged against.
pub fn task_text(prompt: &Message) -> String {
    let Message::User { content } = prompt else {
        return String::new();
    };
    let text = content
        .iter()
        .filter_map(|part| match part {
            UserContent::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    step_done::clip(&text, MAX_TASK_CHARS)
}

/// The question about the results of the round that just acted, or `None` when there is nothing
/// to judge or the request is invalid (the held round then runs as usual).
pub fn request(task: &str, outcomes: &[ToolCallOutcome]) -> Option<SystemOneRequest> {
    if task.trim().is_empty() || outcomes.is_empty() {
        return None;
    }
    let observation = step_done::observation(outcomes.iter().map(|outcome| {
        (
            outcome.name.as_str(),
            &outcome.arguments,
            outcome.text.as_str(),
        )
    }));
    let images: Vec<String> = outcomes
        .iter()
        .flat_map(|outcome| &outcome.images)
        .map(|indexed| {
            format!(
                "data:{};base64,{}",
                indexed.image.media_type.to_mime_type(),
                indexed.image.data
            )
        })
        .collect();
    let skip = images.len().saturating_sub(step_done::MAX_IMAGES);
    step_done::request(task, &observation, images.into_iter().skip(skip).collect()).ok()
}

/// The profile's decision model, or `None` when it has none.
pub async fn resolve_judge(context: &mut ExecutionContext) -> Option<Arc<dyn SystemOneModelLogic>> {
    let state = context.app_state.clone();
    let profile = context.profile.clone();
    let token = context.token.clone();
    let usage = context.model_usage_context();
    let run_label = context.run_id().to_string();
    let resolved = tokio::time::timeout(RESOLVE_TIMEOUT, async move {
        let capabilities = FlowLikeState::completion_model_capabilities(&state).await;
        let devices = state.device_model_probe(Interaction::Allowed {
            run_label: Some(run_label),
        });
        let bit = profile
            .find_decision_model(capabilities, devices.as_ref(), state.http_client.clone())
            .await?;
        state
            .model_factory
            .build_systemone(&bit, state.clone(), token, usage)
            .await
    })
    .await;
    match resolved {
        Ok(Ok(model)) => Some(model),
        Ok(Err(_)) | Err(_) => {
            context.log_message(
                "Early done check is off: the profile has no usable decision model",
                LogLevel::Debug,
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_model_provider::step_done::VERIFIED_TEXT;
    use flow_like_types::json::json;

    fn outcome(name: &str, text: &str) -> ToolCallOutcome {
        ToolCallOutcome {
            id: "1".into(),
            call_id: None,
            name: name.into(),
            arguments: json!({"url": "https://example.com"}),
            text: text.into(),
            images: Vec::new(),
        }
    }

    #[test]
    fn threshold_is_off_unless_set_within_zero_to_one() {
        assert_eq!(threshold(None), None);
        assert_eq!(threshold(Some(0.8)), Some(0.8));
        assert_eq!(threshold(Some(1.0)), Some(1.0));
        assert_eq!(threshold(Some(1.5)), None);
        assert_eq!(threshold(Some(f64::NAN)), None);
        assert_eq!(threshold(Some(-0.1)), None);
    }

    #[test]
    fn a_verified_end_answers_with_the_last_text_else_the_fixed_line() {
        assert_eq!(
            verified_text(Some("Done: file saved".into())),
            "Done: file saved"
        );
        assert_eq!(verified_text(Some("  ".into())), VERIFIED_TEXT);
        assert_eq!(verified_text(None), VERIFIED_TEXT);
    }

    #[test]
    fn request_needs_a_task_and_results() {
        assert!(request("", &[outcome("click", "ok")]).is_none());
        assert!(request("Open the page", &[]).is_none());
        let request = request("Open the page", &[outcome("click", "page open")]).unwrap();
        assert!(
            request.state["latest_observation"]
                .as_str()
                .unwrap()
                .contains("click(")
        );
    }

    #[test]
    fn task_is_the_users_text() {
        let prompt = Message::user("Book the room");
        assert_eq!(task_text(&prompt), "Book the room");
    }
}
