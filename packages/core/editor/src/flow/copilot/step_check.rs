//! The early done check of a bot subtask: after a round that acted, the bot's decision model
//! judges on the settled results whether the whole task is already done, while the next round
//! streams with its calls held back. The hold itself follows
//! `flow_like_model_provider::step_done::hold`: a round without calls is the model's answer and
//! ends the run at once; a round with calls waits for the verdict, which drops them when it
//! verifies; a verdict that arrives first and verifies drops the stream.

use super::*;
use flow_like_model_provider::step_done;
use flow_like_model_provider::systemone::{SystemOneModelLogic, SystemOneRequest};
use futures::future::{BoxFuture, FutureExt, Shared};

/// The decision model that judges a subtask's rounds and the probability that ends the run.
pub(super) type Judge = (Arc<dyn SystemOneModelLogic>, f64);

pub(super) type Verdict = Shared<BoxFuture<'static, Option<f64>>>;

/// The verdict future of a held round, or `None` when nothing is held. A verdict that cannot be
/// had (error, timeout, invalid answer) is `None` inside, which releases the round.
pub(super) fn hold(judge: Option<&Judge>, request: Option<SystemOneRequest>) -> Option<Verdict> {
    let (model, _) = judge?;
    let model = model.clone();
    let request = request?;
    Some(
        async move { step_done::ask(model.as_ref(), &request).await }
            .boxed()
            .shared(),
    )
}

/// The verdict once it is in; never ready when nothing is held.
pub(super) async fn verdict_of(held: &Option<Verdict>) -> Option<f64> {
    match held {
        Some(verdict) => verdict.clone().await,
        None => futures::future::pending().await,
    }
}

pub(super) fn threshold(judge: Option<&Judge>) -> f64 {
    judge.map_or(2.0, |(_, threshold)| *threshold)
}

/// What the round's calls returned, one clipped line per call.
pub(super) fn observe(calls: &[rig::message::ToolCall], results: &[PlatformToolResult]) -> String {
    step_done::observation(results.iter().map(|(id, name, output, _)| {
        let arguments = calls
            .iter()
            .find(|call| call.id == *id)
            .map_or(&Value::Null, |call| &call.function.arguments);
        (name.as_str(), arguments, output.as_str())
    }))
}

/// The question about the results of the round that just acted, or `None` when there is nothing
/// to judge or it is invalid (the next round then runs as usual).
pub(super) fn request(
    task: &str,
    calls: &[rig::message::ToolCall],
    results: &[PlatformToolResult],
) -> Option<SystemOneRequest> {
    if task.trim().is_empty() || results.is_empty() {
        return None;
    }
    let observation = observe(calls, results);
    let images: Vec<String> = results
        .iter()
        .flat_map(|(_, _, _, images)| images)
        .filter_map(|image| {
            image
                .data
                .as_ref()
                .map(|data| format!("data:{};base64,{data}", image.media_type))
        })
        .collect();
    let skip = images.len().saturating_sub(step_done::MAX_IMAGES);
    step_done::request(
        &step_done::clip(task, 4_000),
        &observation,
        images.into_iter().skip(skip).collect(),
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, name: &str, arguments: Value) -> rig::message::ToolCall {
        rig::message::ToolCall {
            id: id.into(),
            call_id: None,
            function: rig::message::ToolFunction {
                name: name.into(),
                arguments,
            },
            signature: None,
            additional_params: None,
        }
    }

    #[test]
    fn the_question_needs_a_task_and_results_and_names_each_call() {
        let calls = [call("a", "click", json!({"target": "save"}))];
        let results = [(
            "a".to_string(),
            "click".to_string(),
            "saved".to_string(),
            Vec::new(),
        )];
        assert!(request("", &calls, &results).is_none());
        assert!(request("Save the file", &calls, &[]).is_none());
        let question = request("Save the file", &calls, &results).unwrap();
        let observation = question.state["latest_observation"].as_str().unwrap();
        assert!(observation.contains("click({\"target\":\"save\"}) returned: saved"));
    }

    #[test]
    fn nothing_is_held_without_a_judge_or_a_question() {
        assert!(hold(None, None).is_none());
        assert_eq!(threshold(None), 2.0);
    }
}
