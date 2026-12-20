//! `browser_act`: one step or several in order, then what changed on the page since the bot's
//! last look instead of a request to look again.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::delta::{self, Look, Whole, cut_lines};
use super::risk;
use super::surface::{SurfaceEvent, SurfaceKind};
use super::{
    BrowserBackend, BrowserState, BrowserStep, DEFAULT_SNAPSHOT_CHARS, MAX_SNAPSHOT_CHARS,
    ScrollTo, SnapshotRequest, backend_of, enforce_site, finish, no_page, report_challenge,
    save_downloads, state_of, surface,
};
use crate::env::ToolEnv;
use crate::error::{ToolError, ToolResult, code};
use crate::outcome::ToolOutput;
use crate::secret_text::{Scrubber, fill_secrets};

pub const MAX_ACT_STEPS: usize = 20;
/// Pauses before looking again at a page an action has not changed yet: many pages answer a
/// click only after a request.
const QUIET_LOOKS: [Duration; 2] = [Duration::from_millis(300), Duration::from_millis(500)];

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BrowserActionKind {
    Click,
    Type,
    Select,
    Press,
    Scroll,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct BrowserActStep {
    /// What to do. `press` sends a key chord (`text`: Enter, Tab, Control+a); `scroll` takes
    /// `text` up, down, top or bottom, or scrolls `ref` into view when `text` is empty.
    pub action: BrowserActionKind,
    /// An element reference such as `e12`. Optional for `press` and for `scroll` of the page.
    #[serde(default, rename = "ref")]
    pub reference: Option<String>,
    /// The text to type, the option to select, the key, or the scroll direction. To type a
    /// password or token, write `{{secret:NAME}}` with the secret's name: the value is filled
    /// in for you and never shown.
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BrowserActArgs {
    /// One step: what to do. `press` sends a key chord (`text`: Enter, Tab, Control+a);
    /// `scroll` takes `text` up, down, top or bottom, or scrolls `ref` into view when `text` is
    /// empty. Leave it out when you give `actions`.
    #[serde(default)]
    pub action: Option<BrowserActionKind>,
    /// An element reference such as `e12`. Optional for `press` and for `scroll` of the page.
    #[serde(default, rename = "ref")]
    pub reference: Option<String>,
    /// The text to type, the option to select, the key, or the scroll direction. To type a
    /// password or token, write `{{secret:NAME}}` with the secret's name: the value is filled
    /// in for you and never shown.
    #[serde(default)]
    pub text: Option<String>,
    /// Several steps instead of `action`, run in order (at most 20), such as filling a form's
    /// fields and pressing its button. Each step takes `action`, `ref` and `text`. The steps stop
    /// at the first that fails; the error names it and still shows what the earlier ones changed.
    #[serde(default)]
    pub actions: Option<Vec<BrowserActStep>>,
    /// Set only when a refused call (confirmation_required) tells you to: the exact value it
    /// gave. Irreversible steps (sending, deleting, paying, entering credentials) run only after
    /// the owner approves that exact call.
    #[serde(default)]
    pub confirm: Option<String>,
    /// Set with 'confirm': the exact description the refused call gave.
    #[serde(default, alias = "confirmWhat")]
    pub confirm_what: Option<String>,
}

impl BrowserActArgs {
    /// The steps to run, checked for shape before any of them runs.
    pub fn steps(&self) -> ToolResult<Vec<BrowserActStep>> {
        match (self.action, &self.actions) {
            (Some(_), Some(_)) => Err(ToolError::invalid(
                "Give 'action' for one step or 'actions' for several, not both",
            )),
            (None, None) => Err(ToolError::invalid(
                "Give 'action' (click, type, select, press or scroll), or 'actions' with several steps",
            )),
            (Some(action), None) => Ok(vec![BrowserActStep {
                action,
                reference: self.reference.clone(),
                text: self.text.clone(),
            }]),
            (None, Some(_)) if self.reference.is_some() || self.text.is_some() => Err(
                ToolError::invalid("With 'actions', 'ref' and 'text' go inside each step"),
            ),
            (None, Some(steps)) if steps.is_empty() => Err(ToolError::invalid(
                "'actions' is empty; give at least one step",
            )),
            (None, Some(steps)) if steps.len() > MAX_ACT_STEPS => Err(ToolError::invalid(format!(
                "'actions' takes at most {MAX_ACT_STEPS} steps, not {}",
                steps.len()
            ))),
            (None, Some(steps)) => Ok(steps.clone()),
        }
    }

    fn batched(&self) -> bool {
        self.actions.is_some()
    }
}

fn require_ref(step: &BrowserActStep) -> ToolResult<String> {
    step.reference
        .as_deref()
        .map(str::trim)
        .filter(|reference| !reference.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            ToolError::invalid(
                "This action needs 'ref', an element reference from browser_snapshot",
            )
        })
}

fn require_text(step: &BrowserActStep, what: &str) -> ToolResult<String> {
    step.text
        .clone()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| ToolError::invalid(format!("This action needs 'text': {what}")))
}

fn optional_ref(step: &BrowserActStep) -> Option<String> {
    step.reference.clone().filter(|r| !r.trim().is_empty())
}

fn scroll_target(text: Option<&str>) -> ToolResult<ScrollTo> {
    match text.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") => Ok(ScrollTo::IntoView),
        Some("up") => Ok(ScrollTo::Up),
        Some("down") => Ok(ScrollTo::Down),
        Some("top") => Ok(ScrollTo::Top),
        Some("bottom") => Ok(ScrollTo::Bottom),
        Some(other) => Err(ToolError::invalid(format!(
            "Scroll 'text' is up, down, top or bottom, not '{other}'"
        ))),
    }
}

async fn build_step(
    env: &dyn ToolEnv,
    step: &BrowserActStep,
    scrubber: &mut Scrubber,
    used: &mut BTreeSet<String>,
) -> ToolResult<BrowserStep> {
    Ok(match step.action {
        BrowserActionKind::Click => BrowserStep::Click {
            reference: require_ref(step)?,
        },
        BrowserActionKind::Type => {
            let text = require_text(step, "what to type")?;
            BrowserStep::Type {
                reference: require_ref(step)?,
                text: fill_secrets(env, &text, scrubber, used).await?,
            }
        }
        BrowserActionKind::Select => {
            let value = require_text(step, "the option to select")?;
            BrowserStep::Select {
                reference: require_ref(step)?,
                value: fill_secrets(env, &value, scrubber, used).await?,
            }
        }
        BrowserActionKind::Press => BrowserStep::Press {
            reference: optional_ref(step),
            key: require_text(step, "the key, such as Enter or Control+a")?,
        },
        BrowserActionKind::Scroll => {
            let direction = scroll_target(step.text.as_deref())?;
            let reference = optional_ref(step);
            if direction == ScrollTo::IntoView && reference.is_none() {
                return Err(ToolError::invalid(
                    "Scroll needs 'ref' or 'text' (up, down, top, bottom)",
                ));
            }
            BrowserStep::Scroll {
                reference,
                direction,
            }
        }
    })
}

/// Errors that end the call as they are: the page was left, the owner took over, the call was
/// cancelled. What the earlier steps changed does not matter then.
fn ends_the_call(error: &ToolError) -> bool {
    matches!(
        error.code,
        code::NEEDS_APPROVAL | code::TAKEN_OVER | code::CANCELLED | code::NOT_YET
    )
}

fn with_fields(mut error: ToolError, fields: Map<String, Value>) -> ToolError {
    match error.details.as_mut().and_then(Value::as_object_mut) {
        Some(details) => details.extend(fields),
        None => error.details = Some(Value::Object(fields)),
    }
    error
}

/// A step's error, naming the step when the call had several.
fn step_error(error: ToolError, steps: &[BrowserActStep], index: usize) -> ToolError {
    let kind = json!(steps[index].action);
    let message = format!(
        "Step {} of {} ({}) failed: {}",
        index + 1,
        steps.len(),
        kind.as_str().unwrap_or("?"),
        error.message
    );
    let mut fields = Map::new();
    fields.insert("failed_step".into(), json!(index));
    with_fields(ToolError { message, ..error }, fields)
}

/// From the moment the last step's input was posted to the first change seen: an event, a new
/// address or a different page. It adds no wait of its own; `None` when nothing changed.
struct ResponseTimer {
    posted: Instant,
    observed: Option<Duration>,
}

impl ResponseTimer {
    fn start() -> Self {
        Self {
            posted: Instant::now(),
            observed: None,
        }
    }

    fn observed(&mut self) {
        self.observed.get_or_insert_with(|| self.posted.elapsed());
    }

    fn response_ms(&self) -> Option<u64> {
        self.observed
            .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
    }
}

/// Why a batch should stop after a step that worked: it opened a dialog or a tab, or the page
/// is at another address. No step of a batch asks for a navigation, so a new address is a surprise.
fn surprise(caused: &[SurfaceEvent], before: &str, after: &str) -> Option<String> {
    if caused
        .iter()
        .any(|event| event.kind == SurfaceKind::DialogOpened)
    {
        return Some("the step opened a dialog".into());
    }
    if caused
        .iter()
        .any(|event| event.kind == SurfaceKind::TabOpened)
    {
        return Some("the step opened a new tab".into());
    }
    (delta::without_fragment(before) != delta::without_fragment(after))
        .then(|| format!("the step loaded {after}"))
}

/// Whether an unchanged page is worth a second look: clicks, keys and choices often answer late.
fn may_answer_late(steps: &[BrowserStep]) -> bool {
    steps.iter().any(|step| {
        matches!(
            step,
            BrowserStep::Click { .. } | BrowserStep::Press { .. } | BrowserStep::Select { .. }
        )
    })
}

/// The page after the steps against the bot's last look: the changes, or the whole page and why.
/// The new look becomes the baseline of the next action. A page that cannot be read (a dialog
/// blocks it) leaves no baseline and says so.
async fn look_after(
    backend: &dyn BrowserBackend,
    state: &BrowserState,
    second_looks: bool,
    timer: &mut ResponseTimer,
) -> ToolResult<(Map<String, Value>, bool)> {
    let before = state.look();
    let interactive_only = before.as_ref().is_some_and(|look| look.interactive_only);
    let max_chars = before
        .as_ref()
        .map_or(DEFAULT_SNAPSHOT_CHARS, |look| look.max_chars);
    let mut pauses = QUIET_LOOKS.iter().take(if second_looks { 2 } else { 0 });
    loop {
        let request = SnapshotRequest {
            max_chars: MAX_SNAPSHOT_CHARS,
            interactive_only,
        };
        let view = match backend.snapshot(request).await {
            Ok(view) => view,
            Err(error) => {
                state.forget_look();
                let mut fields = Map::new();
                fields.insert(
                    "changes_unavailable".into(),
                    json!(format!(
                        "The page could not be read after the action ({error:#}); take a browser_snapshot"
                    )),
                );
                return Ok((fields, false));
            }
        };
        enforce_site(backend, state, &view.page).await?;
        let after = Look::of(view, interactive_only, max_chars);
        let outcome = delta::compare(before.as_ref(), &after);
        if matches!(&outcome, Ok(delta) if delta.is_empty())
            && let Some(pause) = pauses.next()
        {
            flow_like_types::tokio::time::sleep(*pause).await;
            continue;
        }
        if !matches!(&outcome, Ok(delta) if delta.is_empty()) {
            timer.observed();
        }
        let report = report(outcome, &after);
        state.remember_look(after);
        return Ok(report);
    }
}

fn report(outcome: Result<delta::Delta, Whole>, after: &Look) -> (Map<String, Value>, bool) {
    let mut fields = Map::new();
    match outcome {
        Ok(delta) => {
            if delta.is_empty() {
                fields.insert("unchanged".into(), json!(true));
            }
            if let Some(url) = &delta.url {
                fields.insert("url".into(), json!(url));
            }
            if let Some(title) = &delta.title {
                fields.insert("title".into(), json!(title));
            }
            if let Some(focus) = &delta.focus {
                fields.insert("focus".into(), json!(focus));
            }
            if !delta.changes.is_empty() {
                fields.insert("changes".into(), json!(delta.text()));
            }
            if !delta.notes.is_empty() {
                fields.insert("host_note".into(), json!(delta.notes.join("\n")));
            }
            (fields, false)
        }
        Err(whole) => {
            let (text, cut) = cut_lines(&after.text, after.max_chars);
            fields.insert("url".into(), json!(after.url));
            fields.insert("title".into(), json!(after.title));
            fields.insert("snapshot".into(), json!(text));
            fields.insert("snapshot_reason".into(), json!(whole.reason()));
            (fields, cut || after.truncated)
        }
    }
}

pub async fn browser_act(env: &dyn ToolEnv, args: BrowserActArgs) -> ToolResult<ToolOutput> {
    let backend = backend_of(env)?;
    let state = state_of(env);
    let mut scrubber = Scrubber::load(env, &state.secret_names()).await;
    let mut used = BTreeSet::new();
    let result = act_inner(
        env,
        backend.as_ref(),
        &state,
        &args,
        &mut scrubber,
        &mut used,
    )
    .await;
    state.remember_secrets(&used);
    finish(result, &scrubber)
}

async fn act_inner(
    env: &dyn ToolEnv,
    backend: &dyn BrowserBackend,
    state: &BrowserState,
    args: &BrowserActArgs,
    scrubber: &mut Scrubber,
    used: &mut BTreeSet<String>,
) -> ToolResult<ToolOutput> {
    let requests = args.steps()?;
    let named = |error, index| match args.batched() {
        true => step_error(error, &requests, index),
        false => error,
    };
    let start = backend
        .current()
        .await
        .map_err(ToolError::from)?
        .ok_or_else(no_page)?;
    let mut steps = Vec::with_capacity(requests.len());
    for (index, request) in requests.iter().enumerate() {
        let step = build_step(env, request, scrubber, used)
            .await
            .map_err(|error| named(error, index))?;
        steps.push(step);
    }
    risk::refuse_unconfirmed(args, state.look().as_ref(), &start.title, &requests)?;
    surface::absorb(&surface::queue_of(env), backend).await;
    let mut url = start.url;
    let mut timer = ResponseTimer::start();
    let seen = surface::SurfaceQueue::default();
    let mut failed = None;
    let mut stopped = None;
    let mut ran = 0;
    for (index, step) in steps.iter().enumerate() {
        timer = ResponseTimer::start();
        match backend.act(step).await {
            Ok(page) => {
                if let Err(error) = enforce_site(backend, state, &page).await {
                    state.forget_look();
                    return Err(named(error, index));
                }
                ran = index + 1;
                let caused = backend.surface_events().await.unwrap_or_default();
                let unexpected = surprise(&caused, &url, &page.url);
                if !caused.is_empty() || unexpected.is_some() {
                    timer.observed();
                }
                seen.extend(caused);
                url = page.url;
                if let Some(reason) = unexpected.filter(|_| ran < steps.len()) {
                    stopped = Some(reason);
                    break;
                }
            }
            Err(error) => {
                failed = Some((index, ToolError::from(error)));
                break;
            }
        }
    }
    surface::absorb(&seen, backend).await;
    let events = seen.drain();
    let done = &steps[..ran];
    if let Some((index, error)) = failed {
        if index == 0 || ends_the_call(&error) {
            return Err(named(error, index));
        }
        let (mut fields, _) = look_after(backend, state, false, &mut timer).await?;
        fields.insert("completed".into(), json!(index));
        if !events.is_empty() {
            fields.insert("events".into(), json!(events));
        }
        return Err(with_fields(named(error, index), fields));
    }
    let late_look = events.is_empty() && stopped.is_none() && may_answer_late(done);
    let (fields, truncated) = look_after(backend, state, late_look, &mut timer).await?;
    let mut result = Value::Object(fields);
    match args.action {
        Some(action) => result["action"] = json!(action),
        None => result["completed"] = json!(ran),
    }
    if let Some(reason) = stopped {
        result["stopped"] = json!({
            "after_step": ran,
            "remaining": steps.len() - ran,
            "reason": reason,
            "note": "The remaining steps did not run; look at what changed, then send them again if they still apply",
        });
    }
    if let Some(response_ms) = timer.response_ms() {
        result["response_ms"] = json!(response_ms);
    }
    if let Ok(Some(observation)) = backend.observation().await {
        result["observation"] = json!(observation);
    }
    if !events.is_empty() {
        result["events"] = json!(events);
    }
    let challenge = backend.challenge().await.ok().flatten();
    report_challenge(&mut result, challenge, state.mode());
    save_downloads(env, backend, ToolOutput::new(result).truncated(truncated)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(value: Value) -> BrowserActArgs {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn one_step_keeps_the_single_form() {
        let steps = args(json!({ "action": "click", "ref": "e3" }))
            .steps()
            .unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].action, BrowserActionKind::Click);
        assert_eq!(steps[0].reference.as_deref(), Some("e3"));
    }

    #[test]
    fn several_steps_come_in_order() {
        let steps = args(json!({ "actions": [
            { "action": "type", "ref": "e2", "text": "ann@example.com" },
            { "action": "press", "text": "Enter" },
        ] }))
        .steps()
        .unwrap();
        let kinds: Vec<_> = steps.iter().map(|step| step.action).collect();
        assert_eq!(kinds, [BrowserActionKind::Type, BrowserActionKind::Press]);
    }

    #[test]
    fn malformed_batches_are_refused_before_anything_runs() {
        let too_many: Vec<Value> = (0..=MAX_ACT_STEPS)
            .map(|_| json!({ "action": "press", "text": "Tab" }))
            .collect();
        for value in [
            json!({}),
            json!({ "action": "click", "ref": "e1", "actions": [{ "action": "click", "ref": "e2" }] }),
            json!({ "actions": [] }),
            json!({ "actions": too_many }),
            json!({ "actions": [{ "action": "click", "ref": "e2" }], "text": "x" }),
        ] {
            let error = args(value.clone()).steps().unwrap_err();
            assert_eq!(error.code, code::INVALID_ARGS, "{value}");
        }
        assert!(
            serde_json::from_value::<BrowserActArgs>(json!({ "actions": [{ "ref": "e1" }] }))
                .is_err()
        );
    }

    #[test]
    fn a_failed_step_is_named_with_its_place_and_keeps_its_code() {
        let steps = args(json!({ "actions": [
            { "action": "click", "ref": "e1" },
            { "action": "click", "ref": "e9" },
        ] }))
        .steps()
        .unwrap();
        let error = step_error(
            ToolError::new(code::STALE_PAGE, "Stale element ref 'e9'"),
            &steps,
            1,
        );
        assert_eq!(error.code, code::STALE_PAGE);
        assert_eq!(
            error.message,
            "Step 2 of 2 (click) failed: Stale element ref 'e9'"
        );
        assert_eq!(error.details.unwrap()["failed_step"], 1);
    }
}
