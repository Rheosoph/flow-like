//! The owner's notes for one app ("In Mail, sign with ..."), kept as the body of the owner's
//! `app-notes` skill: one `## App` heading per app, one note per line under it. The notes reach
//! the bot as a surface event when that app becomes the frontmost one, never in the prompt or
//! the tool list, and no approval, grant or safety check reads them.

use flow_like_types::bot_skill::{APP_NOTES_SKILL, SkillStatus};

use crate::browser::surface::{SurfaceEvent, SurfaceKind};
use crate::env::ToolEnv;

pub const MAX_APPS: usize = 10;
pub const MAX_LINES: usize = 5;
pub const MAX_LINE_CHARS: usize = 200;

/// An app's name as notes and windows compare it: no case, no `.app` or `.exe`.
pub fn normalize_app(name: &str) -> String {
    let name = name.trim().to_lowercase();
    ["app", "exe"]
        .iter()
        .find_map(|suffix| {
            name.strip_suffix(suffix)
                .and_then(|rest| rest.strip_suffix('.'))
        })
        .unwrap_or(&name)
        .trim()
        .to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppNote {
    pub app: String,
    pub lines: Vec<String>,
}

fn clip(line: &str) -> String {
    line.chars().take(MAX_LINE_CHARS).collect()
}

fn heading_of(line: &str) -> Option<&str> {
    let title = line.trim_start().strip_prefix('#')?.trim_start_matches('#');
    Some(title.trim())
}

/// The notes in `body`: the first [`MAX_APPS`] apps, each with its first [`MAX_LINES`] lines of
/// at most [`MAX_LINE_CHARS`] characters. A repeated app keeps its first section.
pub fn parse(body: &str) -> Vec<AppNote> {
    let mut notes: Vec<AppNote> = Vec::new();
    let mut open = false;
    for line in body.lines() {
        if let Some(title) = heading_of(line) {
            let known = notes
                .iter()
                .any(|note| normalize_app(&note.app) == normalize_app(title));
            open = !title.is_empty() && !known && notes.len() < MAX_APPS;
            if open {
                notes.push(AppNote {
                    app: title.to_string(),
                    lines: Vec::new(),
                });
            }
            continue;
        }
        let text = line.trim().trim_start_matches(['-', '*']).trim();
        if let Some(note) = notes.last_mut().filter(|_| open && !text.is_empty())
            && note.lines.len() < MAX_LINES
        {
            note.lines.push(clip(text));
        }
    }
    notes.retain(|note| !note.lines.is_empty());
    notes
}

pub fn for_app<'a>(notes: &'a [AppNote], app: &str) -> Option<&'a AppNote> {
    let wanted = normalize_app(app);
    notes.iter().find(|note| normalize_app(&note.app) == wanted)
}

/// The event that carries the owner's notes for `app`, when the owner's active skill has some.
pub(crate) async fn event_for(env: &dyn ToolEnv, app: &str) -> Option<SurfaceEvent> {
    let skill = env
        .skills()?
        .get(APP_NOTES_SKILL)
        .await
        .ok()
        .flatten()
        .filter(|skill| skill.status == SkillStatus::Active)?;
    let notes = parse(&skill.body);
    let note = for_app(&notes, app)?;
    let lines: Vec<String> = note.lines.iter().map(|line| format!("- {line}")).collect();
    Some(SurfaceEvent::new(
        SurfaceKind::AppNotes,
        format!("{}:\n{}", note.app, lines.join("\n")),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_names_match_without_case_or_a_suffix() {
        assert_eq!(normalize_app("Mail.app"), "mail");
        assert_eq!(normalize_app(" CHROME.EXE "), "chrome");
        assert_eq!(normalize_app("Mail"), "mail");
        assert_eq!(normalize_app("Pocket.apple"), "pocket.apple");
        assert_eq!(normalize_app("app"), "app");
    }

    #[test]
    fn notes_are_found_by_exact_app_name_only() {
        let notes = parse("## Mail\n- Sign with Felix\n## Visual Studio Code\n- Tabs\n");
        assert_eq!(
            for_app(&notes, "mail.app").unwrap().lines,
            ["Sign with Felix"]
        );
        assert_eq!(
            for_app(&notes, "Visual Studio Code").unwrap().lines,
            ["Tabs"]
        );
        assert!(for_app(&notes, "Mailbox").is_none());
        assert!(for_app(&notes, "Studio").is_none());
        assert!(for_app(&notes, "").is_none());
    }

    #[test]
    fn the_caps_hold_for_apps_lines_and_characters() {
        let long = "x".repeat(MAX_LINE_CHARS + 50);
        let mut body = format!("preface\n## First\n- {long}\n");
        for line in 0..MAX_LINES + 3 {
            body.push_str(&format!("- line {line}\n"));
        }
        for app in 0..MAX_APPS + 4 {
            body.push_str(&format!("## App{app}\n- note\n"));
        }
        let notes = parse(&body);
        assert_eq!(notes.len(), MAX_APPS);
        assert_eq!(notes[0].lines.len(), MAX_LINES);
        assert_eq!(notes[0].lines[0].chars().count(), MAX_LINE_CHARS);
        assert!(for_app(&notes, "App9").is_none());
        assert!(for_app(&notes, "App8").is_some());
    }

    #[test]
    fn a_repeated_app_keeps_its_first_section_and_empty_ones_vanish() {
        let notes = parse("## Mail\n- one\n## mail.app\n- two\n## Empty\n\n## Notes\n* three\n");
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].lines, ["one"]);
        assert_eq!(notes[1].lines, ["three"]);
    }
}
