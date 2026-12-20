//! A window's accessibility tree as compact lines the bot reads, and what changed between two
//! reads. Native trees carry no stable ids, so elements are matched by role and name in order:
//! a different value or state is a change, an element without a partner was added or removed.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use super::UiNode;

/// How deep `computer_read_text` with `source: ui` and `computer_wait` read a window.
pub const UI_DEPTH: usize = 12;
/// Above this many characters of changes the bot gets the whole tree instead.
pub const UI_DELTA_LIMIT: usize = 4_000;
const NAME_LIMIT: usize = 150;
const VALUE_LIMIT: usize = 200;

/// Containers that say nothing by themselves; their children move up a level.
const SILENT_ROLES: &[&str] = &["", "group", "pane", "other", "generic", "unknown"];
/// States every element has or that change without the bot caring.
const QUIET_STATES: &[&str] = &[
    "enabled",
    "focusable",
    "offscreen",
    "visited",
    "multi_line",
    "has_popup",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiLine {
    depth: usize,
    key: String,
    text: String,
    /// The element's number in the read's table; not part of what a line says.
    number: Option<u32>,
}

impl UiLine {
    fn shown(&self) -> String {
        match self.number {
            Some(number) => format!("[{number}] {}", self.text),
            None => self.text.clone(),
        }
    }
}

fn clip(text: &str, limit: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let mut cut: String = flat.chars().take(limit - 1).collect();
    cut.push('…');
    cut
}

fn line_of(node: &UiNode, depth: usize) -> UiLine {
    let mut key = node.role.clone();
    if !node.name.is_empty() {
        key.push_str(&format!(" \"{}\"", clip(&node.name, NAME_LIMIT)));
    }
    let mut text = key.clone();
    for state in node
        .states
        .iter()
        .filter(|state| !QUIET_STATES.contains(&state.as_str()))
    {
        text.push_str(&format!(" [{state}]"));
    }
    if let Some(value) = node
        .value
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        text.push_str(": ");
        text.push_str(&clip(value, VALUE_LIMIT));
    }
    UiLine {
        depth,
        key,
        text,
        number: None,
    }
}

type Numbers = HashMap<Vec<usize>, u32>;

fn walk(
    node: &UiNode,
    depth: usize,
    path: &mut Vec<usize>,
    numbers: &Numbers,
    out: &mut Vec<UiLine>,
) {
    let silent = SILENT_ROLES.contains(&node.role.as_str())
        && node.name.trim().is_empty()
        && node
            .value
            .as_deref()
            .is_none_or(|value| value.trim().is_empty());
    let child_depth = if silent {
        depth
    } else {
        let mut line = line_of(node, depth);
        line.number = numbers.get(path.as_slice()).copied();
        out.push(line);
        depth + 1
    };
    for (index, child) in node.children.iter().enumerate() {
        path.push(index);
        walk(child, child_depth, path, numbers, out);
        path.pop();
    }
}

pub fn lines(tree: &UiNode) -> Vec<UiLine> {
    numbered(tree, &Numbers::new())
}

/// The lines of `tree`, the elements at the paths of `numbers` carrying their number.
pub fn numbered(tree: &UiNode, numbers: &Numbers) -> Vec<UiLine> {
    let mut out = Vec::new();
    walk(tree, 0, &mut Vec::new(), numbers, &mut out);
    out
}

pub fn render(lines: &[UiLine]) -> String {
    lines
        .iter()
        .map(|line| format!("{}- {}", "  ".repeat(line.depth), line.shown()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `+` added, `~` changed and `-` removed lines from `before` to `after`; removals last.
pub fn diff(before: &[UiLine], after: &[UiLine]) -> Vec<String> {
    let mut earlier: HashMap<&str, Vec<&str>> = HashMap::new();
    for line in before.iter().rev() {
        earlier
            .entry(line.key.as_str())
            .or_default()
            .push(line.text.as_str());
    }
    let mut out = Vec::new();
    for line in after {
        match earlier.get_mut(line.key.as_str()).and_then(Vec::pop) {
            Some(text) if text == line.text => {}
            Some(_) => out.push(format!("~ {}", line.shown())),
            None => out.push(format!("+ {}", line.shown())),
        }
    }
    let mut totals: HashMap<&str, usize> = HashMap::new();
    for line in before {
        *totals.entry(line.key.as_str()).or_default() += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for line in before {
        let key = line.key.as_str();
        let matched = totals[key] - earlier.get(key).map_or(0, Vec::len);
        let count = seen.entry(key).or_default();
        *count += 1;
        if *count > matched {
            out.push(format!("- {}", line.key));
        }
    }
    out
}

pub fn changes_chars(changes: &[String]) -> usize {
    changes.iter().map(|line| line.chars().count() + 1).sum()
}

/// Whether an element's name or value contains `needle`, ignoring case.
pub fn shows(lines: &[UiLine], needle: &str) -> bool {
    let needle = needle.trim().to_lowercase();
    !needle.is_empty()
        && lines
            .iter()
            .any(|line| line.text.to_lowercase().contains(&needle))
}

/// A fingerprint of what the lines show, to notice that a window changed.
pub fn signature(lines: &[UiLine]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for line in lines {
        line.depth.hash(&mut hasher);
        line.text.hash(&mut hasher);
    }
    hasher.finish()
}

/// What the read is of: the root element's role and name.
pub fn window_key(lines: &[UiLine]) -> String {
    lines
        .first()
        .map(|line| line.key.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, name: &str, children: Vec<UiNode>) -> UiNode {
        UiNode {
            role: role.into(),
            name: name.into(),
            children,
            ..UiNode::default()
        }
    }

    fn field(name: &str, value: &str, states: &[&str]) -> UiNode {
        UiNode {
            role: "text_field".into(),
            name: name.into(),
            value: Some(value.into()),
            states: states.iter().map(|s| s.to_string()).collect(),
            ..UiNode::default()
        }
    }

    fn mail(to: &str, extra: Vec<UiNode>) -> UiNode {
        let mut body = vec![
            field("To", to, &["enabled", "focused"]),
            node("button", "Send", vec![]),
            node("button", "Attach", vec![]),
        ];
        body.extend(extra);
        node("window", "New Message", vec![node("group", "", body)])
    }

    #[test]
    fn silent_containers_and_quiet_states_are_left_out() {
        let text = render(&lines(&mail("ann@example.com", vec![])));
        assert_eq!(
            text,
            "- window \"New Message\"\n  - text_field \"To\" [focused]: ann@example.com\n  - button \"Send\"\n  - button \"Attach\""
        );
    }

    #[test]
    fn changed_added_and_removed_elements_are_listed() {
        let before = lines(&mail("ann@", vec![node("button", "Attach", vec![])]));
        let after = lines(&mail(
            "ann@example.com",
            vec![node("text", "Draft saved", vec![])],
        ));
        assert_eq!(
            diff(&before, &after),
            [
                "~ text_field \"To\" [focused]: ann@example.com",
                "+ text \"Draft saved\"",
                "- button \"Attach\"",
            ]
        );
        assert!(diff(&after, &after).is_empty());
        assert_ne!(signature(&before), signature(&after));
        assert_eq!(window_key(&after), "window \"New Message\"");
    }

    #[test]
    fn an_element_is_found_by_part_of_its_name_or_value() {
        let read = lines(&mail("ann@example.com", vec![]));
        assert!(shows(&read, "EXAMPLE.com"));
        assert!(shows(&read, "send"));
        assert!(!shows(&read, "Archive"));
        assert!(!shows(&read, "  "));
    }
}
