//! The risk check of `browser_act`: before any step of a call runs, the elements its steps land
//! on are read from the bot's last look at the page and the call is refused when one of them
//! cannot be undone (see [`crate::risk`]). Nothing runs on a refusal.

use super::act::{BrowserActArgs, BrowserActStep, BrowserActionKind};
use super::delta::Look;
use crate::error::ToolResult;
use crate::risk::{self, Act, Reason, Subject};

const CONTEXT_ROWS: usize = 40;
const DIALOG_ROLES: &[&str] = &["dialog", "alertdialog", "alert"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    depth: usize,
    role: String,
    name: String,
    reference: Option<String>,
    focused: bool,
    body: String,
}

fn rows(text: &str) -> Vec<Row> {
    text.lines()
        .filter_map(|raw| {
            let trimmed = raw.trim_start();
            let body = trimmed.strip_prefix("- ")?;
            let role: String = body
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != ':')
                .collect();
            let name = body
                .split_once('"')
                .and_then(|(_, rest)| rest.split_once('"'))
                .map(|(name, _)| name.to_string())
                .unwrap_or_default();
            let reference = body
                .split_once("[ref=")
                .and_then(|(_, rest)| rest.split_once(']'))
                .map(|(reference, _)| reference.to_string());
            Some(Row {
                depth: (raw.len() - trimmed.len()) / 2,
                role,
                name,
                reference,
                focused: body.contains("[focused]"),
                body: body.to_string(),
            })
        })
        .collect()
}

/// The text of the dialog around row `index`, when it is inside one.
fn dialog_around(rows: &[Row], index: usize) -> String {
    let depth = rows[index].depth;
    let Some(start) = rows[..index]
        .iter()
        .rposition(|row| row.depth < depth && DIALOG_ROLES.contains(&row.role.as_str()))
    else {
        return String::new();
    };
    let dialog_depth = rows[start].depth;
    rows[start..]
        .iter()
        .enumerate()
        .take_while(|(offset, row)| *offset == 0 || row.depth > dialog_depth)
        .take(CONTEXT_ROWS)
        .map(|(_, row)| row.body.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// One irreversible step: why, what the owner is shown, and what binds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Finding {
    pub index: usize,
    pub reason: Reason,
    pub action: &'static str,
    pub what: String,
    pub text: Option<String>,
}

fn action_key(kind: BrowserActionKind) -> &'static str {
    match kind {
        BrowserActionKind::Click => "click",
        BrowserActionKind::Type => "type",
        BrowserActionKind::Select => "select",
        BrowserActionKind::Press => "press",
        BrowserActionKind::Scroll => "scroll",
    }
}

fn is_enter(key: &str) -> bool {
    key.rsplit('+')
        .next()
        .map(str::trim)
        .is_some_and(|key| key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("return"))
}

fn find_row<'a>(rows: &'a [Row], reference: &str) -> Option<(usize, &'a Row)> {
    rows.iter()
        .enumerate()
        .find(|(_, row)| row.reference.as_deref() == Some(reference.trim()))
}

fn assess_step(rows: &[Row], index: usize, step: &BrowserActStep, page: &str) -> Option<Finding> {
    let target = step
        .reference
        .as_deref()
        .and_then(|reference| find_row(rows, reference))
        .or_else(|| {
            (step.action == BrowserActionKind::Press)
                .then(|| rows.iter().enumerate().find(|(_, row)| row.focused))
                .flatten()
        });
    let act = match step.action {
        BrowserActionKind::Click => Act::Press,
        BrowserActionKind::Type => Act::Type,
        BrowserActionKind::Press if step.text.as_deref().is_some_and(is_enter) => Act::Submit,
        _ => return None,
    };
    let (role, name, context) = match target {
        Some((row_index, row)) => (
            row.role.as_str(),
            row.name.as_str(),
            dialog_around(rows, row_index),
        ),
        None => ("", "", String::new()),
    };
    let reason = risk::classify(
        act,
        &Subject {
            role,
            names: &[name],
            secure: false,
            context: &context,
        },
    )?;
    Some(Finding {
        index,
        reason,
        action: action_key(step.action),
        what: risk::describe(reason, role, &[name], page),
        text: step.text.clone(),
    })
}

/// The steps of a call that cannot be undone, read from the last look at the page.
pub(super) fn assess(look_text: &str, page: &str, steps: &[BrowserActStep]) -> Vec<Finding> {
    let rows = rows(look_text);
    steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| assess_step(&rows, index, step, page))
        .collect()
}

/// Refuses a call whose steps include an irreversible one the call does not carry the owner's
/// confirmation for. Without a look at the page, references cannot be read and nothing is classified.
pub(super) fn refuse_unconfirmed(
    args: &BrowserActArgs,
    look: Option<&Look>,
    page: &str,
    steps: &[BrowserActStep],
) -> ToolResult<()> {
    let findings = assess(look.map_or("", |look| look.text.as_str()), page, steps);
    let given = args
        .confirm
        .as_deref()
        .zip(args.confirm_what.as_deref())
        .map(|(hash, what)| (hash.trim(), what.trim()));
    check(given, &findings)
}

/// Passes when the call carries the confirmation of exactly these steps; the binding covers every
/// irreversible step of the call, its place, kind, target and text.
fn check(given: Option<(&str, &str)>, findings: &[Finding]) -> ToolResult<()> {
    let Some(first) = findings.first() else {
        return Ok(());
    };
    let what = findings
        .iter()
        .map(|finding| format!("step {}: {}", finding.index + 1, finding.what))
        .collect::<Vec<_>>()
        .join("; ");
    let action = findings
        .iter()
        .map(|finding| format!("{}@{}", finding.action, finding.index))
        .collect::<Vec<_>>()
        .join(",");
    let text = findings
        .iter()
        .map(|finding| finding.text.as_deref().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\u{1f}");
    risk::gate(
        given,
        first.reason,
        super::BROWSER_ACT,
        &action,
        &what,
        Some(&text),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::code;
    use serde_json::json;

    const PAGE: &str = "\
- heading \"Inbox\" [level=1] [ref=e1]
- textbox \"Message #general\" [focused] [ref=e2]
- textbox \"Search\" [ref=e3]
- button \"Send\" [ref=e4]
- button \"Save draft\" [ref=e5]
- textbox \"Password\" [ref=e6]
- dialog \"Confirm\" [ref=e7]:
  - paragraph [ref=e8]: Delete 3 files permanently?
  - button \"OK\" [ref=e9]
  - button \"Cancel\" [ref=e10]
- button \"Bestellen\" [ref=e11]
- button \"OK\" [ref=e12]";

    fn steps(value: serde_json::Value) -> Vec<BrowserActStep> {
        serde_json::from_value(value).unwrap()
    }

    fn reasons(value: serde_json::Value) -> Vec<(usize, Reason)> {
        assess(PAGE, "Chat", &steps(value))
            .into_iter()
            .map(|finding| (finding.index, finding.reason))
            .collect()
    }

    #[test]
    fn a_click_on_send_or_order_is_irreversible_and_save_is_not() {
        assert_eq!(
            reasons(json!([
                { "action": "click", "ref": "e4" },
                { "action": "click", "ref": "e5" },
                { "action": "click", "ref": "e11" },
            ])),
            [(0, Reason::Send), (2, Reason::Purchase)]
        );
    }

    #[test]
    fn a_plain_ok_is_judged_by_its_dialog_and_only_inside_one() {
        assert_eq!(
            reasons(json!([{ "action": "click", "ref": "e9" }])),
            [(0, Reason::Delete)]
        );
        assert!(reasons(json!([{ "action": "click", "ref": "e12" }])).is_empty());
        assert!(reasons(json!([{ "action": "click", "ref": "e10" }])).is_empty());
    }

    #[test]
    fn typing_into_a_password_field_is_entering_credentials() {
        assert_eq!(
            reasons(json!([
                { "action": "type", "ref": "e6", "text": "hunter2" },
                { "action": "type", "ref": "e3", "text": "{{secret:LOGIN}}" },
                { "action": "type", "ref": "e6", "text": "{{secret:PASSWORD}}" },
                { "action": "type", "ref": "e3", "text": "cats" },
            ])),
            [(0, Reason::Credentials), (2, Reason::Credentials)]
        );
    }

    #[test]
    fn enter_sends_from_a_message_field_and_not_from_a_search_field() {
        assert_eq!(
            reasons(json!([{ "action": "press", "text": "Enter" }])),
            [(0, Reason::Send)]
        );
        assert!(reasons(json!([{ "action": "press", "ref": "e3", "text": "Enter" }])).is_empty());
        assert!(reasons(json!([{ "action": "press", "text": "Tab" }])).is_empty());
    }

    #[test]
    fn a_call_runs_only_with_the_confirmation_of_exactly_its_irreversible_steps() {
        let call = steps(json!([
            { "action": "type", "ref": "e3", "text": "hi" },
            { "action": "click", "ref": "e4" },
        ]));
        let findings = assess(PAGE, "Chat", &call);
        let refused = check(None, &findings).expect_err("needs confirmation");
        assert_eq!(refused.code, code::CONFIRMATION_REQUIRED);
        let details = refused.details.expect("details");
        let (hash, what) = (
            details[risk::CONFIRM].as_str().unwrap().to_string(),
            details[risk::CONFIRM_WHAT].as_str().unwrap().to_string(),
        );
        assert!(check(Some((&hash, &what)), &findings).is_ok());

        let other = steps(json!([
            { "action": "type", "ref": "e3", "text": "hi" },
            { "action": "click", "ref": "e11" },
        ]));
        assert!(check(Some((&hash, &what)), &assess(PAGE, "Chat", &other)).is_err());
        let moved = steps(json!([{ "action": "click", "ref": "e4" }]));
        assert!(check(Some((&hash, &what)), &assess(PAGE, "Chat", &moved)).is_err());
    }

    #[test]
    fn the_card_shows_the_text_of_a_batch_the_tool_parses() {
        let call = json!({
            "actions": [
                { "action": "type", "ref": "e3", "text": "hi there" },
                { "action": "click", "ref": "e4" },
            ],
            "confirm": "abc",
            "confirm_what": "step 2: send a message - button \"Send\"",
        });
        let parsed: BrowserActArgs = serde_json::from_value(call.clone()).expect("browser args");
        assert_eq!(parsed.steps().expect("steps").len(), 2);
        let card = risk::ask_message(&call).expect("card");
        assert!(card.ends_with("It types: \"hi there\"."), "{card}");
    }

    #[test]
    fn a_call_without_irreversible_steps_passes() {
        let findings = assess(
            PAGE,
            "Chat",
            &steps(json!([{ "action": "click", "ref": "e5" }])),
        );
        assert!(check(None, &findings).is_ok());
    }
}
