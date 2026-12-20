//! What changed on a page between two snapshots. Snapshot lines are keyed by their element
//! reference: the browser keeps a ref while its node and its role and name stay, so a ref that is
//! missing afterwards is gone and one that is new was added. Lines without a ref (text) are
//! compared as a multiset.

use std::collections::HashMap;

use super::{MAX_SNAPSHOT_CHARS, SnapshotView};

/// Above this many characters of changes the bot gets the whole page instead.
pub const DELTA_LIMIT: usize = 4_000;

/// One read of the page the bot knows: the baseline of the next action's changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub document: Option<String>,
    pub url: String,
    pub title: String,
    pub text: String,
    pub truncated: bool,
    pub interactive_only: bool,
    /// How much of the page the bot asks to see when it gets the whole page.
    pub max_chars: usize,
}

impl Look {
    /// The view, kept to at most [`MAX_SNAPSHOT_CHARS`] on whole lines.
    pub fn of(view: SnapshotView, interactive_only: bool, max_chars: usize) -> Self {
        let (text, cut) = head_lines(&view.text, MAX_SNAPSHOT_CHARS);
        Self {
            document: view.document,
            url: view.page.url,
            title: view.page.title,
            text,
            truncated: view.truncated || cut,
            interactive_only,
            max_chars,
        }
    }
}

/// Why the bot gets the whole page instead of the changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whole {
    NoBaseline,
    NewDocument,
    TooLarge,
}

impl Whole {
    pub fn reason(self) -> &'static str {
        match self {
            Self::NoBaseline => {
                "There was no earlier snapshot to compare with, so this is the whole page."
            }
            Self::NewDocument => {
                "The page loaded a new document: this is the whole page and every earlier reference is gone."
            }
            Self::TooLarge => {
                "Too much changed to list: this is the whole page. References that still show kept their meaning."
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delta {
    /// `+ ` added, `~ ` changed and `- ` removed lines, in page order; removals last.
    pub changes: Vec<String>,
    /// The focused element's line when the focus moved; `none` when nothing has focus now.
    pub focus: Option<String>,
    pub url: Option<String>,
    pub title: Option<String>,
    /// Lines the host put in front of the snapshot, such as the owner's takeover note.
    pub notes: Vec<String>,
}

impl Delta {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
            && self.focus.is_none()
            && self.url.is_none()
            && self.title.is_none()
    }

    pub fn text(&self) -> String {
        self.changes.join("\n")
    }

    fn chars(&self) -> usize {
        self.changes
            .iter()
            .map(|line| line.chars().count() + 1)
            .sum()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    depth: usize,
    reference: Option<String>,
    body: String,
}

impl Line {
    fn focused(&self) -> bool {
        self.body.contains("[focused]")
    }

    /// Role and name without states, ref or content: what a removed element was.
    fn head(&self) -> &str {
        let end = self.body.find(" [").unwrap_or(self.body.len());
        self.body[..end].trim_end_matches(':')
    }
}

fn reference_of(body: &str) -> Option<String> {
    let start = body.find("[ref=")? + "[ref=".len();
    let end = body[start..].find(']')? + start;
    Some(body[start..end].to_string())
}

/// The snapshot's element lines (a link's `/url:` line joins its link) and its host notes.
fn parse(text: &str) -> (Vec<Line>, Vec<String>) {
    let mut lines: Vec<Line> = Vec::new();
    let mut notes = Vec::new();
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        if raw.len() == trimmed.len() && trimmed.starts_with('[') && trimmed.ends_with(']') {
            notes.push(trimmed.to_string());
            continue;
        }
        let depth = (raw.len() - trimmed.len()) / 2;
        let body = trimmed.strip_prefix("- ").unwrap_or(trimmed);
        if let Some(url) = body.strip_prefix("/url:")
            && let Some(link) = lines.last_mut()
        {
            link.body.push_str(" →");
            link.body.push_str(url);
            continue;
        }
        lines.push(Line {
            depth,
            reference: reference_of(body),
            body: body.to_string(),
        });
    }
    (lines, notes)
}

fn same_document(before: &Look, after: &Look) -> bool {
    match (&before.document, &after.document) {
        (Some(before), Some(after)) => before == after,
        _ => without_fragment(&before.url) == without_fragment(&after.url),
    }
}

pub(super) fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// Prefixes the added and changed lines of `after` in page order. A run of added lines keeps the
/// nesting it has inside the run, so a new dialog shows with its fields under it.
fn additions(before: &[Line], after: &[Line]) -> Vec<String> {
    let known: HashMap<&str, &str> = before
        .iter()
        .filter_map(|line| Some((line.reference.as_deref()?, line.body.as_str())))
        .collect();
    let mut texts: HashMap<&str, usize> = HashMap::new();
    for line in before.iter().filter(|line| line.reference.is_none()) {
        *texts.entry(line.body.as_str()).or_default() += 1;
    }
    let mut out = Vec::new();
    let mut run_base: Option<usize> = None;
    for line in after {
        let added = match line.reference.as_deref() {
            Some(reference) => match known.get(reference) {
                None => true,
                Some(body) if *body != line.body => {
                    run_base = None;
                    out.push(format!("~ {}", line.body));
                    continue;
                }
                Some(_) => false,
            },
            None => match texts.get_mut(line.body.as_str()) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            },
        };
        if !added {
            run_base = None;
            continue;
        }
        let base = *run_base.get_or_insert(line.depth);
        let indent = "  ".repeat(line.depth.saturating_sub(base));
        out.push(format!("+ {indent}{}", line.body));
    }
    out
}

/// `- ` lines for what `before` had and `after` lacks; an element removed with its container is
/// covered by the container's line. Past the end of a cut snapshot nothing counts as removed.
fn removals(before: &[Line], after: &[Line], after_truncated: bool) -> Vec<String> {
    let present: HashMap<&str, ()> = after
        .iter()
        .filter_map(|line| Some((line.reference.as_deref()?, ())))
        .collect();
    let mut texts: HashMap<&str, usize> = HashMap::new();
    for line in after.iter().filter(|line| line.reference.is_none()) {
        *texts.entry(line.body.as_str()).or_default() += 1;
    }
    let horizon = if after_truncated {
        before
            .iter()
            .rposition(|line| {
                line.reference
                    .as_deref()
                    .is_some_and(|r| present.contains_key(r))
            })
            .unwrap_or(0)
    } else {
        before.len()
    };
    let mut out = Vec::new();
    let mut removed_depth: Option<usize> = None;
    for line in before.iter().take(horizon + usize::from(!after_truncated)) {
        if removed_depth.is_some_and(|depth| line.depth > depth) {
            continue;
        }
        removed_depth = None;
        let gone = match line.reference.as_deref() {
            Some(reference) => !present.contains_key(reference),
            None => match texts.get_mut(line.body.as_str()) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            },
        };
        if !gone {
            continue;
        }
        removed_depth = Some(line.depth);
        out.push(match line.reference.as_deref() {
            Some(reference) => format!("- {reference} {}", line.head()),
            None => format!("- {}", line.body),
        });
    }
    out
}

fn focus_of(lines: &[Line]) -> Option<&Line> {
    lines.iter().find(|line| line.focused())
}

/// The changes from `before` to `after`, or why the bot gets the whole page.
pub fn compare(before: Option<&Look>, after: &Look) -> Result<Delta, Whole> {
    let before = before.ok_or(Whole::NoBaseline)?;
    if !same_document(before, after) {
        return Err(Whole::NewDocument);
    }
    let (old, _) = parse(&before.text);
    let (new, notes) = parse(&after.text);
    let mut changes = additions(&old, &new);
    changes.extend(removals(&old, &new, after.truncated));
    let focus = match (focus_of(&old), focus_of(&new)) {
        (Some(was), Some(now)) if was.body == now.body => None,
        (None, None) => None,
        (_, Some(now)) => Some(now.body.clone()),
        (Some(_), None) => Some("none".to_string()),
    };
    let delta = Delta {
        changes,
        focus,
        url: (before.url != after.url).then(|| after.url.clone()),
        title: (before.title != after.title).then(|| after.title.clone()),
        notes,
    };
    if delta.chars() > DELTA_LIMIT {
        return Err(Whole::TooLarge);
    }
    Ok(delta)
}

/// At most `max_chars` characters of `text` on whole lines (a first line longer than that is
/// cut inside), the characters kept, and the total.
fn head(text: &str, max_chars: usize) -> (String, usize, usize) {
    let total = text.chars().count();
    if total <= max_chars {
        return (text.to_string(), total, total);
    }
    let mut kept = String::new();
    let mut used = 0;
    for line in text.lines() {
        let length = line.chars().count() + 1;
        if used + length > max_chars {
            break;
        }
        kept.push_str(line);
        kept.push('\n');
        used += length;
    }
    if kept.is_empty() {
        kept = text.chars().take(max_chars).collect();
        used = max_chars;
    }
    (kept, used, total)
}

fn head_lines(text: &str, max_chars: usize) -> (String, bool) {
    let (kept, used, total) = head(text, max_chars);
    (kept, used < total)
}

/// The first `max_chars` characters of `text` on whole lines, ending with how much was cut, and
/// whether anything was.
pub fn cut_lines(text: &str, max_chars: usize) -> (String, bool) {
    let (mut kept, used, total) = head(text, max_chars);
    if used == total {
        return (kept, false);
    }
    kept.push_str(&format!("…[{} more characters truncated]", total - used));
    (kept, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(text: &str) -> Look {
        Look {
            document: Some("T1/L1".into()),
            url: "https://shop.example/cart".into(),
            title: "Cart".into(),
            text: text.into(),
            truncated: false,
            interactive_only: false,
            max_chars: 12_000,
        }
    }

    const CART: &str = "\
- heading \"Cart\" [level=1] [ref=e1]
- textbox \"Coupon\" [ref=e2]
- button \"Apply\" [ref=e3]
- link \"Help\" [ref=e4]:
  - /url: https://shop.example/help
- text: 2 items
- dialog \"Cookies\" [ref=e5]:
  - button \"Accept\" [ref=e6]
  - button \"Reject\" [ref=e7]";

    #[test]
    fn added_changed_and_removed_refs_are_listed_and_the_rest_is_left_out() {
        let after = "\
- heading \"Cart\" [level=1] [ref=e1]
- textbox \"Coupon\" [focused] [ref=e2]: SAVE10
- button \"Apply\" [ref=e3]
- link \"Help\" [ref=e4]:
  - /url: https://shop.example/help
- text: 2 items
- text: Coupon applied
- region \"Totals\" [ref=e8]:
  - text: 18.00 EUR";
        let delta = compare(Some(&look(CART)), &look(after)).unwrap();
        assert_eq!(
            delta.changes,
            [
                "~ textbox \"Coupon\" [focused] [ref=e2]: SAVE10",
                "+ text: Coupon applied",
                "+ region \"Totals\" [ref=e8]:",
                "+   text: 18.00 EUR",
                "- e5 dialog \"Cookies\"",
            ]
        );
        assert_eq!(
            delta.focus.as_deref(),
            Some("textbox \"Coupon\" [focused] [ref=e2]: SAVE10")
        );
        assert_eq!(delta.url, None);
        assert!(!delta.is_empty());
    }

    #[test]
    fn an_unchanged_page_has_an_empty_delta() {
        let delta = compare(Some(&look(CART)), &look(CART)).unwrap();
        assert!(delta.is_empty(), "{delta:?}");
    }

    #[test]
    fn a_link_target_change_counts_as_a_change_of_the_link() {
        let after = CART.replace("/help", "/faq");
        let delta = compare(Some(&look(CART)), &look(&after)).unwrap();
        assert_eq!(
            delta.changes,
            ["~ link \"Help\" [ref=e4]: → https://shop.example/faq"]
        );
    }

    #[test]
    fn url_and_title_changes_within_the_document_are_reported() {
        let mut after = look(CART);
        after.url = "https://shop.example/cart#step2".into();
        after.title = "Cart – step 2".into();
        let delta = compare(Some(&look(CART)), &after).unwrap();
        assert_eq!(
            delta.url.as_deref(),
            Some("https://shop.example/cart#step2")
        );
        assert_eq!(delta.title.as_deref(), Some("Cart – step 2"));
        assert!(delta.changes.is_empty());
    }

    #[test]
    fn a_new_document_or_no_baseline_falls_back_to_the_whole_page() {
        let mut after = look(CART);
        after.document = Some("T1/L2".into());
        assert_eq!(compare(Some(&look(CART)), &after), Err(Whole::NewDocument));
        assert_eq!(compare(None, &look(CART)), Err(Whole::NoBaseline));
        let mut unknown = look(CART);
        unknown.document = None;
        unknown.url = "https://shop.example/checkout#top".into();
        assert_eq!(
            compare(Some(&look(CART)), &unknown),
            Err(Whole::NewDocument)
        );
        unknown.url = "https://shop.example/cart#top".into();
        assert!(compare(Some(&look(CART)), &unknown).is_ok());
    }

    #[test]
    fn changes_past_the_limit_fall_back_to_the_whole_page() {
        let many: String = (100..400)
            .map(|n| format!("- button \"Product number {n}\" [ref=e{n}]\n"))
            .collect();
        let after = format!("{CART}\n{many}");
        assert_eq!(
            compare(Some(&look(CART)), &look(&after)),
            Err(Whole::TooLarge)
        );
    }

    #[test]
    fn a_cut_snapshot_does_not_report_its_cut_tail_as_removed() {
        let mut after = look(
            "- heading \"Cart\" [level=1] [ref=e1]\n- textbox \"Coupon\" [ref=e2]\n- button \"Apply\" [ref=e3]",
        );
        after.truncated = true;
        let delta = compare(Some(&look(CART)), &after).unwrap();
        assert!(delta.changes.is_empty(), "{:?}", delta.changes);
        after.text = "- heading \"Cart\" [level=1] [ref=e1]\n- button \"Apply\" [ref=e3]".into();
        let delta = compare(Some(&look(CART)), &after).unwrap();
        assert_eq!(delta.changes, ["- e2 textbox \"Coupon\""]);
    }

    #[test]
    fn host_notes_are_kept_apart_from_the_page() {
        let after = format!("[The owner used the browser]\n{CART}");
        let delta = compare(Some(&look(CART)), &look(&after)).unwrap();
        assert!(delta.changes.is_empty());
        assert_eq!(delta.notes, ["[The owner used the browser]"]);
    }

    #[test]
    fn lines_are_cut_whole_and_say_how_much_is_missing() {
        let (kept, cut) = cut_lines("aaaa\nbbbb\ncccc", 11);
        assert!(cut);
        assert_eq!(kept, "aaaa\nbbbb\n…[4 more characters truncated]");
        assert_eq!(cut_lines("short", 100), ("short".to_string(), false));
        let (kept, cut) = cut_lines(&"x".repeat(50), 10);
        assert!(cut && kept.starts_with("xxxxxxxxxx…"));
    }
}
