//! What `computer_act` lands on: an element the bot numbered in a ui read (re-read just before
//! the action, refused as `stale_target` when it changed) or the element under a pixel or the
//! focus, which the risk check reads so that a click on Send, Delete or Buy is never run on the
//! session grant alone.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use flow_like_types::tokio;

use super::elements::{self, Entry, Table, Tables};
use super::ui::{self, UI_DEPTH};
use super::{
    ComputerActArgs, ComputerAction, ComputerActionKind, ComputerBackend, ElementOp, PointerButton,
    UI_TTL, UiNode, WindowSummary, build_action,
};
use crate::env::ToolEnv;
use crate::error::{ToolError, ToolResult, code};
use crate::risk::{self, Act, Reason, Subject};
use crate::secret_text::Scrubber;

const TABLES_KEY: &str = "computer:elements";
/// The longest the app's first reaction is waited for while the screenshot is taken.
const RESPONSE_BOUND: Duration = Duration::from_millis(1_500);
const RESPONSE_POLL: Duration = Duration::from_millis(40);
const ANCESTORS_NAMED: usize = 2;
const NAMED_ANCESTOR_ROLES: &[&str] =
    &["button", "link", "menu_item", "list_item", "toggle_button"];

pub(super) fn tables_of(env: &dyn ToolEnv) -> Option<std::sync::Arc<Tables>> {
    let sessions = env.sessions()?;
    let tables = sessions
        .get(TABLES_KEY)
        .and_then(|value| value.downcast::<Tables>().ok())
        .unwrap_or_default();
    sessions.put(TABLES_KEY, tables.clone(), UI_TTL);
    Some(tables)
}

/// The table of a ui read, and whether it is a new one. A `changes` read of the window the
/// latest table is of keeps that table's numbers, so the numbers the bot holds stay true; every
/// other read numbers the window afresh.
pub(super) fn number_read(
    env: &dyn ToolEnv,
    tree: &UiNode,
    changes: bool,
) -> Option<(Table, bool)> {
    let tables = tables_of(env)?;
    if changes
        && let Some(latest) = tables
            .get(None)
            .filter(|table| table.window_title == tree.name)
    {
        return Some((latest, false));
    }
    Some((tables.read(tree), true))
}

/// What the call does once its target is settled.
pub(super) enum Plan {
    Action(ComputerAction),
    Element {
        entry: Box<Entry>,
        op: ElementOp,
        then: Option<ComputerAction>,
    },
}

fn stale(message: impl Into<String>) -> ToolError {
    ToolError::new(code::STALE_TARGET, message)
}

fn known_entry(
    env: &dyn ToolEnv,
    args: &ComputerActArgs,
    number: u32,
) -> ToolResult<(Entry, Table)> {
    let table = tables_of(env)
        .and_then(|tables| tables.get(args.table))
        .ok_or_else(|| {
            ToolError::not_found(
                "No element table to act on: read the window first with computer_read_text source ui",
            )
        })?;
    let entry = table.entry(number).cloned().ok_or_else(|| {
        ToolError::not_found(format!(
            "The element table {} has no element {number} (it numbers 1 to {}); read the window again",
            table.id,
            table.entries.len()
        ))
    })?;
    Ok((entry, table))
}

fn button_of(args: &ComputerActArgs) -> PointerButton {
    args.button.unwrap_or(PointerButton::Left)
}

/// The plan of a call that names an element: pressing kinds press it, typing kinds focus it and
/// then type.
pub(super) async fn plan(
    env: &dyn ToolEnv,
    args: &ComputerActArgs,
    scrubber: &mut Scrubber,
    used: &mut BTreeSet<String>,
) -> ToolResult<(Plan, Option<Table>)> {
    let Some(number) = args.element else {
        return Ok((
            Plan::Action(build_action(env, args, scrubber, used).await?),
            None,
        ));
    };
    if args.x.is_some() || args.y.is_some() {
        return Err(ToolError::invalid(
            "Give 'element' or 'x' and 'y', not both",
        ));
    }
    let (entry, table) = known_entry(env, args, number)?;
    let button = button_of(args);
    let (op, then) = match args.action {
        ComputerActionKind::Click => (ElementOp::Press { button, count: 1 }, None),
        ComputerActionKind::DoubleClick => (ElementOp::Press { button, count: 2 }, None),
        ComputerActionKind::TripleClick => (ElementOp::Press { button, count: 3 }, None),
        ComputerActionKind::Type | ComputerActionKind::Paste => (
            ElementOp::Focus,
            Some(build_action(env, args, scrubber, used).await?),
        ),
        ComputerActionKind::SelectAll => (
            ElementOp::Focus,
            Some(ComputerAction::SelectAll { at: None }),
        ),
        _ => {
            return Err(ToolError::invalid(
                "'element' works with click, double_click, triple_click, type, paste and select_all; use 'x' and 'y' for the rest",
            ));
        }
    };
    Ok((
        Plan::Element {
            entry: Box::new(entry),
            op,
            then,
        },
        Some(table),
    ))
}

/// An element as the risk check reads it.
#[derive(Debug, Default, Clone)]
pub(super) struct Seen {
    role: String,
    names: Vec<String>,
    secure: bool,
    context: String,
    app: String,
}

impl Seen {
    fn of(node: &UiNode, ancestors: &[&UiNode], context: String, app: String) -> Self {
        let mut names: Vec<String> = [Some(node.name.as_str()), node.description.as_deref()]
            .into_iter()
            .flatten()
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .collect();
        names.extend(
            ancestors
                .iter()
                .rev()
                .take(ANCESTORS_NAMED)
                .filter(|parent| NAMED_ANCESTOR_ROLES.contains(&parent.role.as_str()))
                .map(|parent| parent.name.clone())
                .filter(|name| !name.trim().is_empty()),
        );
        Self {
            role: node.role.clone(),
            names,
            secure: node.secure,
            context,
            app,
        }
    }

    fn classify(&self, act: Act) -> Option<Reason> {
        let names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        risk::classify(
            act,
            &Subject {
                role: &self.role,
                names: &names,
                secure: self.secure,
                context: &self.context,
            },
        )
    }

    fn describe(&self, reason: Reason) -> String {
        let names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        risk::describe(reason, &self.role, &names, &self.app)
    }
}

/// What reading the target found.
#[derive(Debug, Default)]
pub(super) struct Inspection {
    pub seen: Option<Seen>,
    /// A fingerprint of the window before the action, to notice its first reaction.
    pub baseline: Option<u64>,
}

fn window_of(tree: &UiNode) -> String {
    tree.name.clone()
}

fn failed_read(error: flow_like_types::Error) -> ToolError {
    match error.downcast::<ToolError>() {
        Ok(tool) => tool,
        Err(error) => stale(format!(
            "The window of this element can no longer be read ({error:#}); read it again with computer_read_text source ui"
        )),
    }
}

/// Re-reads an element and refuses it when it is no longer the element the table named.
async fn refresh(
    backend: &dyn ComputerBackend,
    entry: &Entry,
) -> ToolResult<Option<(UiNode, UiNode)>> {
    if entry.window.starts_with("atspi:") {
        return Ok(None);
    }
    let tree = backend
        .ui_tree(Some(&entry.window), UI_DEPTH)
        .await
        .map_err(failed_read)?;
    let fresh = elements::locate(&tree, &entry.path)
        .cloned()
        .ok_or_else(|| stale("The element is gone from its window; read it again"))?;
    let window = fresh
        .id
        .as_deref()
        .and_then(elements::locator)
        .map_or_else(|| entry.window.clone(), |found| found.window);
    if let Some(why) = elements::changed(entry, &fresh, &window) {
        return Err(stale(format!(
            "Element {} ({} \"{}\") is not what you read: {why}. Read the window again.",
            entry.number, entry.node.role, entry.node.name
        )));
    }
    Ok(Some((tree, fresh)))
}

fn act_for(args: &ComputerActArgs, action: Option<&ComputerAction>) -> Option<Act> {
    match action {
        Some(ComputerAction::Click { .. }) => Some(Act::Press),
        Some(ComputerAction::Type { .. } | ComputerAction::Paste { .. }) => Some(Act::Type),
        Some(ComputerAction::Key { chord }) if is_enter(chord) => Some(Act::Submit),
        Some(_) => None,
        None => match args.action {
            ComputerActionKind::Click
            | ComputerActionKind::DoubleClick
            | ComputerActionKind::TripleClick => Some(Act::Press),
            ComputerActionKind::Type | ComputerActionKind::Paste => Some(Act::Type),
            _ => None,
        },
    }
}

fn is_enter(chord: &str) -> bool {
    chord
        .rsplit('+')
        .next()
        .map(str::trim)
        .is_some_and(|key| key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("return"))
}

/// The act the risk check classifies for this plan, if any.
pub(super) fn risk_act(args: &ComputerActArgs, plan: &Plan) -> Option<Act> {
    match plan {
        Plan::Action(action) => act_for(args, Some(action)),
        Plan::Element {
            then: Some(then), ..
        } => act_for(args, Some(then)),
        Plan::Element { then: None, .. } => act_for(args, None),
    }
}

/// Reads what the action lands on. An element is always re-read and checked (a stale target is
/// refused even when its act is not classified); a pixel, the focus or a key press reads the
/// frontmost window only when the risk check needs it.
pub(super) async fn inspect(
    backend: &dyn ComputerBackend,
    plan: &Plan,
    table: Option<&Table>,
    act: Option<Act>,
) -> ToolResult<Inspection> {
    match plan {
        Plan::Element { entry, .. } => {
            let remembered = table
                .map(|table| table.context.as_str())
                .unwrap_or_default();
            let Some((tree, fresh)) = refresh(backend, entry).await? else {
                return Ok(Inspection {
                    seen: Some(Seen::of(
                        &entry.node,
                        &[],
                        remembered.to_string(),
                        String::new(),
                    )),
                    baseline: None,
                });
            };
            let context = format!("{remembered} {}", elements::dialog_text(&tree));
            Ok(Inspection {
                seen: Some(Seen::of(&fresh, &[], context, window_of(&tree))),
                baseline: Some(ui::signature(&ui::lines(&tree))),
            })
        }
        Plan::Action(action) => {
            let Some(act) = act else {
                return Ok(Inspection::default());
            };
            let Ok(front) = backend.ui_tree(None, UI_DEPTH).await else {
                return Ok(Inspection::default());
            };
            let baseline = Some(ui::signature(&ui::lines(&front)));
            let point = match (act, action) {
                (Act::Press, ComputerAction::Click { x, y, .. }) => {
                    backend.desktop_point(*x, *y).await.ok().flatten()
                }
                _ => None,
            };
            let behind = match point {
                Some(point) => window_at(backend, point)
                    .await
                    .filter(|window| !window.focused),
                None => None,
            };
            let tree = match behind {
                Some(window) => backend
                    .ui_tree(Some(&window.id), UI_DEPTH)
                    .await
                    .unwrap_or(front),
                None => front,
            };
            let context = elements::dialog_text(&tree);
            let app = window_of(&tree);
            let seen = match (act, action) {
                (Act::Press, ComputerAction::Click { .. }) => point.and_then(|point| {
                    let chain = elements::chain_at(&tree, point);
                    chain
                        .split_last()
                        .map(|(node, ancestors)| Seen::of(node, ancestors, context, app))
                }),
                _ => elements::focused(&tree).map(|node| Seen::of(node, &[], context, app)),
            };
            Ok(Inspection { seen, baseline })
        }
    }
}

/// The window that holds a desktop point: the focused one when it does, else the first listed
/// (the platforms list front to back).
async fn window_at(backend: &dyn ComputerBackend, point: (i32, i32)) -> Option<WindowSummary> {
    let windows = backend.windows_listed(false).await.ok()?;
    let holds = |window: &&WindowSummary| {
        window.onscreen
            && !window.minimized
            && point.0 >= window.x
            && point.1 >= window.y
            && i64::from(point.0) < i64::from(window.x) + i64::from(window.width)
            && i64::from(point.1) < i64::from(window.y) + i64::from(window.height)
    };
    let holding: Vec<&WindowSummary> = windows.iter().filter(holds).collect();
    holding
        .iter()
        .find(|window| window.focused)
        .or(holding.first())
        .map(|window| (*window).clone())
}

/// Refuses an irreversible action that this call does not carry the owner's confirmation for.
pub(super) fn check_risk(
    args: &ComputerActArgs,
    act: Option<Act>,
    inspection: &Inspection,
    secrets_used: bool,
) -> ToolResult<()> {
    let Some(act) = act else { return Ok(()) };
    let seen = inspection.seen.clone().unwrap_or_default();
    let reason = match (&inspection.seen, secrets_used && act == Act::Type) {
        (Some(read), true) if read.secure => None,
        (Some(read), true) => read.classify(act).or(Some(Reason::Credentials)),
        _ => seen.classify(act),
    };
    let Some(reason) = reason else {
        return Ok(());
    };
    let given = args
        .confirm
        .as_deref()
        .zip(args.confirm_what.as_deref())
        .map(|(hash, what)| (hash.trim(), what.trim()));
    risk::gate(
        given,
        reason,
        super::COMPUTER_ACT,
        args.action.key(),
        &seen.describe(reason),
        args.text.as_deref(),
    )
}

/// Performs the plan. An element is pressed or focused through accessibility; where that fails
/// the backend clicks its centre, and a focus that cannot be set is a click on the element.
pub(super) async fn run(backend: &dyn ComputerBackend, plan: &Plan) -> ToolResult<String> {
    let (entry, op, then) = match plan {
        Plan::Action(action) => return backend.act(action).await.map_err(ToolError::from),
        Plan::Element { entry, op, then } => (entry, op, then),
    };
    let mut done = match backend.act_element(&entry.node, op).await {
        Ok(done) => done,
        Err(error)
            if matches!(op, ElementOp::Focus) && error.downcast_ref::<ToolError>().is_none() =>
        {
            let press = ElementOp::Press {
                button: PointerButton::Left,
                count: 1,
            };
            backend
                .act_element(&entry.node, &press)
                .await
                .map_err(ToolError::from)?
        }
        Err(error) => return Err(ToolError::from(error)),
    };
    if let Some(then) = then {
        let next = backend.act(then).await.map_err(ToolError::from)?;
        done = format!("{done}; {next}");
    }
    Ok(done)
}

/// Waits for the first change of the window after the input, for at most [`RESPONSE_BOUND`].
async fn first_change(
    backend: &dyn ComputerBackend,
    baseline: u64,
    posted: Instant,
) -> Option<Duration> {
    while posted.elapsed() < RESPONSE_BOUND {
        if let Ok(tree) = backend.ui_tree(None, UI_DEPTH).await
            && ui::signature(&ui::lines(&tree)) != baseline
        {
            return Some(posted.elapsed());
        }
        tokio::time::sleep(RESPONSE_POLL).await;
    }
    None
}

/// Runs `after` (the screenshot the call takes anyway) while watching for the app's reaction,
/// so the measurement adds no wait: it lasts at most as long as `after`.
pub(super) async fn watched<T>(
    backend: &dyn ComputerBackend,
    baseline: Option<u64>,
    posted: Instant,
    after: impl std::future::Future<Output = T>,
) -> (T, Option<Duration>) {
    let Some(baseline) = baseline else {
        return (after.await, None);
    };
    let watch = first_change(backend, baseline, posted);
    tokio::pin!(after, watch);
    let mut reaction = None;
    let mut watching = true;
    loop {
        tokio::select! {
            done = &mut after => return (done, reaction),
            found = &mut watch, if watching => {
                reaction = found;
                watching = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_with_or_without_modifiers_submits() {
        for chord in ["Enter", "Return", "Control+Enter", "meta+return"] {
            assert!(is_enter(chord), "{chord}");
        }
        assert!(!is_enter("Control+c"));
        assert!(!is_enter("Tab"));
    }
}
