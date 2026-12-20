//! The numbered elements of a window read, and the check that an element is still what the bot
//! was told it is. A read numbers the elements the bot can act on first, then the rest that show
//! something, in reading order and up to a cap; `computer_act` takes such a number and, just
//! before acting, re-reads the element and refuses with `stale_target` when its role, name,
//! description, frame or window changed. A changed value is not a change: typing changes it.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use serde_json::Value;

use super::{UiBounds, UiNode};

pub const ELEMENT_CAP: usize = 150;
pub const TABLES_KEPT: usize = 8;
const FRAME_TOLERANCE: i32 = 1;
const ROW_BAND: i32 = 8;
const CONTEXT_CHARS: usize = 400;

const ACTIONABLE_ROLES: &[&str] = &[
    "button",
    "toggle_button",
    "link",
    "text_field",
    "checkbox",
    "radio_button",
    "combo_box",
    "menu_item",
    "tab",
    "list_item",
    "tree_item",
    "slider",
    "spin_button",
];

const DIALOG_ROLES: &[&str] = &["dialog", "alert", "sheet"];

/// One element of a table: what the bot was told, without its children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub number: u32,
    pub node: UiNode,
    pub path: Vec<usize>,
    pub window: String,
}

/// The elements of one read of one window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub id: u32,
    pub window_title: String,
    /// What the dialogs of the window said when it was read.
    pub context: String,
    pub entries: Vec<Entry>,
}

impl Table {
    pub fn entry(&self, number: u32) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.number == number)
    }
}

/// The platform handle of an element: which window it is in and where in that window's tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locator {
    pub window: String,
    pub path: Vec<usize>,
}

pub fn locator(id: &str) -> Option<Locator> {
    let value: Value = serde_json::from_str(id).ok()?;
    let window = value.get("window_id")?.as_str()?.to_string();
    let path = value
        .get("path")?
        .as_array()?
        .iter()
        .map(|index| index.as_u64().map(|index| index as usize))
        .collect::<Option<Vec<_>>>()?;
    Some(Locator { window, path })
}

fn is_actionable(node: &UiNode) -> bool {
    node.bounds.is_some_and(|bounds| bounds.area() > 0)
        && (ACTIONABLE_ROLES.contains(&node.role.as_str())
            || node.actions.iter().any(|action| action == "invoke"))
}

fn shows(node: &UiNode) -> bool {
    node.bounds.is_some_and(|bounds| bounds.area() > 0)
        && (!node.name.trim().is_empty()
            || node
                .value
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty()))
}

fn reading_key(node: &UiNode) -> (i32, i32) {
    node.bounds.map_or((i32::MAX, i32::MAX), |bounds| {
        (bounds.y / ROW_BAND, bounds.x)
    })
}

fn collect<'a>(node: &'a UiNode, out: &mut Vec<&'a UiNode>) {
    out.push(node);
    for child in &node.children {
        collect(child, out);
    }
}

fn bare(node: &UiNode) -> UiNode {
    UiNode {
        children: Vec::new(),
        value: None,
        ..node.clone()
    }
}

/// Numbers the elements of `tree` that have a platform handle. Actionable ones come first in
/// reading order, then the others that show text, up to [`ELEMENT_CAP`] in all.
pub fn number(tree: &UiNode, id: u32) -> Table {
    let mut all = Vec::new();
    collect(tree, &mut all);
    let with_handle = |node: &&UiNode| {
        node.id
            .as_deref()
            .is_some_and(|handle| locator(handle).is_some())
    };
    let mut actionable: Vec<&UiNode> = all
        .iter()
        .skip(1)
        .copied()
        .filter(|node| with_handle(node) && is_actionable(node))
        .collect();
    actionable.sort_by_key(|node| reading_key(node));
    let mut others: Vec<&UiNode> = all
        .iter()
        .skip(1)
        .copied()
        .filter(|node| with_handle(node) && !is_actionable(node) && shows(node))
        .collect();
    others.sort_by_key(|node| reading_key(node));
    let entries = actionable
        .into_iter()
        .chain(others)
        .take(ELEMENT_CAP)
        .enumerate()
        .filter_map(|(index, node)| {
            let found = locator(node.id.as_deref()?)?;
            Some(Entry {
                number: index as u32 + 1,
                node: bare(node),
                path: found.path,
                window: found.window,
            })
        })
        .collect();
    Table {
        id,
        window_title: tree.name.clone(),
        context: dialog_text(tree),
        entries,
    }
}

/// Element numbers by tree path, for the numbered lines of a read. With `tree`, only elements
/// that still are what the table says (same role and name) keep their number.
pub fn numbers_by_path(table: &Table, tree: Option<&UiNode>) -> HashMap<Vec<usize>, u32> {
    table
        .entries
        .iter()
        .filter(|entry| {
            tree.is_none_or(|tree| {
                locate(tree, &entry.path).is_some_and(|node| {
                    node.role == entry.node.role && node.name == entry.node.name
                })
            })
        })
        .map(|entry| (entry.path.clone(), entry.number))
        .collect()
}

/// What the dialogs, alerts and sheets of the window say, as one short line.
pub fn dialog_text(tree: &UiNode) -> String {
    let mut all = Vec::new();
    collect(tree, &mut all);
    let mut parts = Vec::new();
    for dialog in all
        .iter()
        .filter(|node| DIALOG_ROLES.contains(&node.role.as_str()))
    {
        let mut inside = Vec::new();
        collect(dialog, &mut inside);
        for node in inside {
            for text in [Some(node.name.as_str()), node.value.as_deref()]
                .into_iter()
                .flatten()
            {
                let text = text.trim();
                if !text.is_empty() {
                    parts.push(text);
                }
            }
        }
    }
    let joined = parts.join(" ");
    joined.chars().take(CONTEXT_CHARS).collect()
}

/// The node at `path` of `tree`; the root for an empty path.
pub fn locate<'a>(tree: &'a UiNode, path: &[usize]) -> Option<&'a UiNode> {
    path.iter()
        .try_fold(tree, |node, index| node.children.get(*index))
}

/// Why `fresh` is no longer the element `known` was numbered as; `None` when it is the same.
/// The value is left out: the bot types into fields, and a typed value is no new target.
pub fn changed(known: &Entry, fresh: &UiNode, fresh_window: &str) -> Option<&'static str> {
    if known.window != fresh_window {
        return Some("it is in another window or program now");
    }
    if known.node.role != fresh.role {
        return Some("its role changed");
    }
    if known.node.name != fresh.name || known.node.description != fresh.description {
        return Some("its name changed");
    }
    match (known.node.bounds, fresh.bounds) {
        (Some(before), Some(after)) if !before.near(&after, FRAME_TOLERANCE) => {
            Some("it moved or was resized")
        }
        (Some(_), None) | (None, Some(_)) => Some("its position is no longer known"),
        _ => None,
    }
}

/// The elements around a desktop point, outermost first: the smallest one that holds the point
/// is last, its enclosing elements before it.
pub fn chain_at(tree: &UiNode, point: (i32, i32)) -> Vec<&UiNode> {
    fn walk<'a>(
        node: &'a UiNode,
        point: (i32, i32),
        stack: &mut Vec<&'a UiNode>,
        best: &mut Option<(i64, Vec<&'a UiNode>)>,
    ) {
        let holds = node.bounds.is_some_and(|bounds| bounds.contains(point));
        if holds {
            stack.push(node);
            let area = node
                .bounds
                .map_or(i64::MAX, |bounds: UiBounds| bounds.area());
            if best.as_ref().is_none_or(|(smallest, _)| area <= *smallest) {
                *best = Some((area, stack.clone()));
            }
        }
        for child in &node.children {
            walk(child, point, stack, best);
        }
        if holds {
            stack.pop();
        }
    }
    let mut best = None;
    walk(tree, point, &mut Vec::new(), &mut best);
    best.map(|(_, chain)| chain).unwrap_or_default()
}

/// The deepest focused element of the tree.
pub fn focused(tree: &UiNode) -> Option<&UiNode> {
    let inside = tree.children.iter().find_map(focused);
    inside.or_else(|| {
        tree.states
            .iter()
            .any(|state| state == "focused")
            .then_some(tree)
    })
}

/// The tables of a session's reads, newest last.
#[derive(Default)]
pub struct Tables {
    inner: Mutex<(u32, VecDeque<Table>)>,
}

impl Tables {
    /// Numbers `tree` as a new read and keeps it, dropping the oldest beyond [`TABLES_KEPT`].
    pub fn read(&self, tree: &UiNode) -> Table {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.0 += 1;
        let table = number(tree, inner.0);
        inner.1.push_back(table.clone());
        while inner.1.len() > TABLES_KEPT {
            inner.1.pop_front();
        }
        table
    }

    /// The table `id`, or the latest.
    pub fn get(&self, id: Option<u32>) -> Option<Table> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match id {
            Some(id) => inner.1.iter().find(|table| table.id == id).cloned(),
            None => inner.1.back().cloned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: i32, y: i32, width: i32, height: i32) -> Option<UiBounds> {
        Some(UiBounds {
            x,
            y,
            width,
            height,
        })
    }

    fn handle(window: &str, path: &[usize]) -> Option<String> {
        Some(
            serde_json::json!({ "window_id": window, "path": path, "role": "x", "name": null })
                .to_string(),
        )
    }

    fn node(role: &str, name: &str, bounds: Option<UiBounds>, children: Vec<UiNode>) -> UiNode {
        UiNode {
            role: role.into(),
            name: name.into(),
            bounds,
            children,
            ..UiNode::default()
        }
    }

    fn with_ids(mut node: UiNode, window: &str, path: Vec<usize>) -> UiNode {
        node.id = handle(window, &path);
        node.children = node
            .children
            .into_iter()
            .enumerate()
            .map(|(index, child)| {
                let mut next = path.clone();
                next.push(index);
                with_ids(child, window, next)
            })
            .collect();
        node
    }

    fn mail() -> UiNode {
        with_ids(
            node(
                "window",
                "New Message",
                at(0, 0, 800, 600),
                vec![
                    node("text", "Draft", at(10, 10, 60, 16), vec![]),
                    node("button", "Send", at(700, 560, 80, 30), vec![]),
                    node("text_field", "To", at(10, 40, 400, 24), vec![]),
                    node("button", "Attach", at(600, 560, 80, 30), vec![]),
                ],
            ),
            "7",
            vec![],
        )
    }

    #[test]
    fn actionable_elements_come_first_in_reading_order() {
        let table = number(&mail(), 1);
        let names: Vec<_> = table
            .entries
            .iter()
            .map(|entry| (entry.number, entry.node.name.as_str()))
            .collect();
        assert_eq!(names, [(1, "To"), (2, "Attach"), (3, "Send"), (4, "Draft")]);
        assert_eq!(table.entry(3).unwrap().path, [1]);
        assert_eq!(table.entry(3).unwrap().window, "7");
        assert_eq!(table.window_title, "New Message");
    }

    #[test]
    fn a_table_holds_at_most_the_cap() {
        let buttons = (0..ELEMENT_CAP + 40)
            .map(|index| {
                node(
                    "button",
                    &format!("B{index}"),
                    at(0, index as i32 * 20, 50, 18),
                    vec![],
                )
            })
            .collect();
        let tree = with_ids(
            node("window", "Many", at(0, 0, 100, 9000), buttons),
            "9",
            vec![],
        );
        let table = number(&tree, 1);
        assert_eq!(table.entries.len(), ELEMENT_CAP);
        assert_eq!(table.entries.last().unwrap().number as usize, ELEMENT_CAP);
    }

    #[test]
    fn elements_without_a_handle_or_a_position_are_not_numbered() {
        let mut tree = mail();
        tree.children[1].id = None;
        tree.children[3].bounds = None;
        let names: Vec<_> = number(&tree, 1)
            .entries
            .iter()
            .map(|entry| entry.node.name.clone())
            .collect();
        assert_eq!(names, ["To", "Draft"]);
    }

    #[test]
    fn only_the_last_eight_tables_are_kept() {
        let tables = Tables::default();
        for _ in 0..TABLES_KEPT + 3 {
            tables.read(&mail());
        }
        assert!(tables.get(Some(3)).is_none());
        assert!(tables.get(Some(4)).is_some());
        assert_eq!(tables.get(None).unwrap().id as usize, TABLES_KEPT + 3);
    }

    fn known() -> Entry {
        number(&mail(), 1).entry(3).unwrap().clone()
    }

    #[test]
    fn the_same_element_is_not_stale_even_with_another_value() {
        let mut fresh = node("button", "Send", at(700, 560, 80, 30), vec![]);
        fresh.value = Some("typed since".into());
        assert_eq!(changed(&known(), &fresh, "7"), None);
        fresh.bounds = at(701, 559, 80, 30);
        assert_eq!(changed(&known(), &fresh, "7"), None);
    }

    #[test]
    fn a_changed_role_name_frame_or_window_is_stale() {
        let same = node("button", "Send", at(700, 560, 80, 30), vec![]);
        let mut role = same.clone();
        role.role = "link".into();
        let mut name = same.clone();
        name.name = "Delete".into();
        let mut described = same.clone();
        described.description = Some("Sends it".into());
        let mut moved = same.clone();
        moved.bounds = at(700, 520, 80, 30);
        let mut gone = same.clone();
        gone.bounds = None;
        for fresh in [role, name, described, moved, gone] {
            assert!(changed(&known(), &fresh, "7").is_some(), "{fresh:?}");
        }
        assert_eq!(
            changed(&known(), &same, "8"),
            Some("it is in another window or program now")
        );
    }

    #[test]
    fn a_handle_gives_its_window_and_path() {
        let id = handle("12", &[1, 4, 0]).unwrap();
        assert_eq!(
            locator(&id),
            Some(Locator {
                window: "12".into(),
                path: vec![1, 4, 0]
            })
        );
        assert_eq!(locator("nonsense"), None);
    }

    #[test]
    fn the_smallest_element_at_a_point_comes_last() {
        let tree = mail();
        let chain = chain_at(&tree, (710, 570));
        let names: Vec<_> = chain.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["New Message", "Send"]);
        assert!(chain_at(&tree, (5000, 5000)).is_empty());
    }

    #[test]
    fn the_focused_element_and_dialog_text_are_found() {
        let mut tree = mail();
        tree.children[2].states = vec!["focused".into()];
        assert_eq!(focused(&tree).unwrap().name, "To");
        let dialog = node(
            "dialog",
            "Delete files?",
            at(0, 0, 10, 10),
            vec![node(
                "text",
                "5 files will be removed permanently",
                None,
                vec![],
            )],
        );
        let tree = node("window", "Finder", None, vec![dialog]);
        assert_eq!(
            dialog_text(&tree),
            "Delete files? 5 files will be removed permanently"
        );
    }
}
