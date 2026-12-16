//! Which actions of `computer_act` and `browser_act` cannot be taken back, and the owner's answer
//! to one exact such action.
//!
//! A standing grant (`computer:session`, a site) covers every click, so an irreversible one is
//! refused with `confirmation_required` and the call is re-issued with `confirm` and
//! `confirm_what`. A call carrying `confirm` has no grant scope (a grant never covers it), so it
//! runs only on a one-time answer to exactly those arguments, or on an authorization inferred for
//! them. The tool then recomputes the binding from the element it reads at that moment: a
//! confirmation that does not match the real target, action or text is refused.
//!
//! Classification is deterministic and keyword based (English and German). A decision model may
//! raise a risk through [`raise`], never lower one.

use serde_json::{Value, json};

use crate::error::{ToolError, ToolResult, code};
use crate::files::sha256_hex;

pub const CONFIRM: &str = "confirm";
pub const CONFIRM_WHAT: &str = "confirm_what";
const HASH_CHARS: usize = 32;
const WHAT_CHARS: usize = 160;
const TYPED_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Send,
    Delete,
    Purchase,
    Credentials,
}

impl Reason {
    pub fn key(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Delete => "delete",
            Self::Purchase => "purchase",
            Self::Credentials => "credentials",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Send => "send a message, email or post",
            Self::Delete => "delete files or data",
            Self::Purchase => "buy something or pay",
            Self::Credentials => "enter credentials",
        }
    }
}

/// What is done to the element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// Click, tap or activate it.
    Press,
    /// Type or paste text into it.
    Type,
    /// Press Enter with it focused.
    Submit,
}

/// The element an action lands on, as far as its accessibility says.
#[derive(Debug, Clone, Copy)]
pub struct Subject<'a> {
    pub role: &'a str,
    /// Its name, description, placeholder and the like.
    pub names: &'a [&'a str],
    pub secure: bool,
    /// The text of the dialog around it, read only for a plain "OK" or "Yes".
    pub context: &'a str,
}

const EDITABLE: &[&str] = &[
    "text_field",
    "textbox",
    "text_area",
    "textarea",
    "searchbox",
    "search_field",
    "combo_box",
    "combobox",
    "spin_button",
    "spinbutton",
    "slider",
];

const CONTAINERS: &[&str] = &[
    "window",
    "dialog",
    "alertdialog",
    "document",
    "group",
    "pane",
    "toolbar",
    "application",
    "table",
    "list",
    "tree",
    "heading",
    "menu",
    "menu_bar",
    "form",
    "region",
    "main",
    "navigation",
    "rootwebarea",
    "webarea",
];

type Words = &'static [&'static str];
type Phrases = &'static [&'static [&'static str]];

const SEND: (Words, Phrases) = (
    &[
        "send",
        "sending",
        "senden",
        "sende",
        "versenden",
        "absenden",
        "abschicken",
        "verschicken",
        "post",
        "posten",
        "publish",
        "veröffentlichen",
        "veroeffentlichen",
        "submit",
        "tweet",
        "einreichen",
    ],
    &[],
);

const DELETE: (Words, Phrases) = (
    &[
        "delete",
        "deleting",
        "erase",
        "destroy",
        "wipe",
        "löschen",
        "loeschen",
        "lösche",
        "endgültig",
        "unwiderruflich",
        "permanently",
    ],
    &[&["empty", "trash"], &["papierkorb", "leeren"]],
);

const PURCHASE: (Words, Phrases) = (
    &[
        "buy",
        "purchase",
        "pay",
        "kaufen",
        "bestellen",
        "bezahlen",
        "zahlen",
        "zahlungspflichtig",
        "kostenpflichtig",
    ],
    &[
        &["place", "order"],
        &["order", "now"],
        &["confirm", "order"],
        &["complete", "order"],
        &["bestellung", "abschließen"],
        &["bestellung", "abschliessen"],
    ],
);

const CREDENTIALS: (Words, Phrases) = (
    &[
        "password",
        "passwort",
        "kennwort",
        "passcode",
        "pin",
        "cvv",
        "cvc",
        "otp",
        "kartennummer",
        "2fa",
    ],
    &[
        &["security", "code"],
        &["sicherheitscode"],
        &["card", "number"],
        &["verification", "code"],
        &["bestätigungscode"],
    ],
);

const COMPOSE: Words = &[
    "message",
    "nachricht",
    "chat",
    "comment",
    "kommentar",
    "reply",
    "antwort",
    "compose",
    "tweet",
    "post",
];

const SEARCH: Words = &["search", "suche", "suchen", "find", "filter"];

const CONFIRM_WORDS: Words = &[
    "ok",
    "yes",
    "ja",
    "confirm",
    "bestätigen",
    "bestaetigen",
    "continue",
    "weiter",
    "proceed",
    "sure",
];

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

fn mentions(tokens: &[String], (words, phrases): (Words, Phrases)) -> bool {
    tokens.iter().any(|token| words.contains(&token.as_str()))
        || phrases.iter().any(|phrase| {
            tokens
                .windows(phrase.len())
                .any(|window| window.iter().zip(phrase.iter()).all(|(a, b)| a == b))
        })
}

fn any_word(tokens: &[String], words: Words) -> bool {
    tokens.iter().any(|token| words.contains(&token.as_str()))
}

fn intent(tokens: &[String]) -> Option<Reason> {
    [
        (DELETE, Reason::Delete),
        (PURCHASE, Reason::Purchase),
        (SEND, Reason::Send),
    ]
    .into_iter()
    .find(|(table, _)| mentions(tokens, *table))
    .map(|(_, reason)| reason)
}

fn names_of(subject: &Subject) -> Vec<String> {
    subject.names.iter().flat_map(|name| tokens(name)).collect()
}

fn credentials(subject: &Subject, names: &[String]) -> Option<Reason> {
    (subject.secure || mentions(names, CREDENTIALS)).then_some(Reason::Credentials)
}

/// The reason `act` on `subject` cannot be undone, if the element says so.
pub fn classify(act: Act, subject: &Subject) -> Option<Reason> {
    let names = names_of(subject);
    match act {
        Act::Type => credentials(subject, &names),
        Act::Submit => credentials(subject, &names).or_else(|| {
            if any_word(&names, SEARCH) {
                return None;
            }
            (any_word(&names, COMPOSE) || mentions(&names, SEND)).then_some(Reason::Send)
        }),
        Act::Press => {
            let role = subject.role.to_lowercase();
            if EDITABLE.contains(&role.as_str()) || CONTAINERS.contains(&role.as_str()) {
                return None;
            }
            intent(&names).or_else(|| {
                (any_word(&names, CONFIRM_WORDS) && !names.is_empty())
                    .then(|| intent(&tokens(subject.context)))
                    .flatten()
            })
        }
    }
}

/// A decision model's reading can only add a reason, never remove one found by the rules.
pub fn raise(found: Option<Reason>, model: Option<Reason>) -> Option<Reason> {
    found.or(model)
}

fn flat(text: &str) -> String {
    flat_to(text, WHAT_CHARS)
}

fn flat_to(text: &str, limit: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match joined.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &joined[..end]),
        None => joined,
    }
}

/// How the target reads to the owner and in the binding: `send a message… - button "Send" in Mail`.
pub fn describe(reason: Reason, role: &str, names: &[&str], app: &str) -> String {
    let name = names.first().copied().unwrap_or_default();
    let place = if app.trim().is_empty() {
        String::new()
    } else {
        format!(" in {}", flat(app))
    };
    format!(
        "{} - {role} \"{}\"{place}",
        reason.label(),
        flat(name).replace('"', "'")
    )
}

/// The binding of one action: tool, action, target description and the typed text.
pub fn binding(tool: &str, action: &str, what: &str, text: Option<&str>) -> String {
    let text = text
        .map(|text| sha256_hex(text.as_bytes()))
        .unwrap_or_default();
    let digest = sha256_hex(format!("{tool}\0{action}\0{what}\0{text}").as_bytes());
    digest[..HASH_CHARS].to_string()
}

/// What a call states about the action it asks to be run unchecked.
pub fn confirmation(args: &Value) -> Option<(&str, &str)> {
    let text = |key: &str, camel: &str| {
        args.get(key)
            .or_else(|| args.get(camel))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    Some((text(CONFIRM, CONFIRM)?, text(CONFIRM_WHAT, "confirmWhat")?))
}

/// Whether the call asks to run one irreversible action. Such a call has no grant scope.
pub fn is_per_action(tool: &str, args: &Value) -> bool {
    matches!(tool, "computer_act" | "browser_act")
        && args
            .get(CONFIRM)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
}

/// What the owner is asked for a call that carries a confirmation.
pub fn ask_message(args: &Value) -> Option<String> {
    let what = args
        .get(CONFIRM_WHAT)
        .or_else(|| args.get("confirmWhat"))
        .and_then(Value::as_str)?;
    let typed: Vec<String> = typed_texts(args)
        .iter()
        .map(|text| format!("\"{}\"", flat_to(text, TYPED_CHARS).replace('"', "'")))
        .collect();
    let types = if typed.is_empty() {
        String::new()
    } else {
        format!(" It types: {}.", typed.join(", "))
    };
    Some(format!(
        "The bot wants to take an action that cannot be undone: {}.{types}",
        flat(what)
    ))
}

/// The texts a call types, as the model wrote them: a stored secret is still its `{{secret:NAME}}`.
fn typed_texts(args: &Value) -> Vec<&str> {
    let steps = args
        .get("actions")
        .and_then(Value::as_array)
        .map(|steps| steps.iter().filter_map(typed_text).collect::<Vec<_>>())
        .unwrap_or_default();
    steps.into_iter().chain(typed_text(args)).collect()
}

fn typed_text(step: &Value) -> Option<&str> {
    matches!(
        step.get("action").and_then(Value::as_str),
        Some("type" | "paste")
    )
    .then(|| step.get("text").and_then(Value::as_str))
    .flatten()
    .filter(|text| !text.trim().is_empty())
}

/// Passes when the call's confirmation is the one for exactly this action and target.
pub fn gate(
    given: Option<(&str, &str)>,
    reason: Reason,
    tool: &str,
    action: &str,
    what: &str,
    text: Option<&str>,
) -> ToolResult<()> {
    let hash = binding(tool, action, what, text);
    if given == Some((hash.as_str(), what)) {
        return Ok(());
    }
    let advice = if given.is_some() {
        "The confirmation you gave is not for this action, target and text"
    } else {
        "This action cannot be undone"
    };
    Err(ToolError::new(
        code::CONFIRMATION_REQUIRED,
        format!(
            "{advice}: {what}. Nothing was done. If the task needs it, call again with the same arguments plus {CONFIRM}=\"{hash}\" and {CONFIRM_WHAT}=\"{what}\"; the owner is then asked about exactly this action. If the owner refuses, do not try again."
        ),
    )
    .with_details(json!({
        "reason": reason.key(),
        "confirm": hash,
        "confirm_what": what,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(role: &str, name: &str) -> Option<Reason> {
        classify(
            Act::Press,
            &Subject {
                role,
                names: &[name],
                secure: false,
                context: "",
            },
        )
    }

    #[test]
    fn irreversible_buttons_are_found_in_english_and_german() {
        for (name, reason) in [
            ("Send", Reason::Send),
            ("Senden", Reason::Send),
            ("Jetzt absenden", Reason::Send),
            ("Publish", Reason::Send),
            ("Delete", Reason::Delete),
            ("Löschen", Reason::Delete),
            ("Endgültig löschen", Reason::Delete),
            ("Empty Trash", Reason::Delete),
            ("Buy now", Reason::Purchase),
            ("Jetzt kaufen", Reason::Purchase),
            ("Zahlungspflichtig bestellen", Reason::Purchase),
            ("Bezahlen", Reason::Purchase),
            ("Pay", Reason::Purchase),
            ("Place order", Reason::Purchase),
        ] {
            assert_eq!(press("button", name), Some(reason), "{name}");
        }
        assert_eq!(
            press("link", "Bestellung abschließen"),
            Some(Reason::Purchase)
        );
    }

    #[test]
    fn everyday_buttons_are_not_irreversible() {
        for name in [
            "Save",
            "Speichern",
            "Open",
            "Öffnen",
            "Close",
            "Schließen",
            "Search",
            "Suchen",
            "Cancel",
            "Order history",
            "Payment methods",
            "Attach",
            "Reply",
            "Back",
        ] {
            assert_eq!(press("button", name), None, "{name}");
        }
    }

    #[test]
    fn containers_and_fields_are_not_pressed_as_buttons() {
        assert_eq!(press("window", "Send feedback"), None);
        assert_eq!(press("text_field", "Send to"), None);
        assert_eq!(press("heading", "Delete account"), None);
    }

    #[test]
    fn a_plain_ok_takes_its_risk_from_the_dialog() {
        let ask = |context| {
            classify(
                Act::Press,
                &Subject {
                    role: "button",
                    names: &["OK"],
                    secure: false,
                    context,
                },
            )
        };
        assert_eq!(ask("Delete 5 files permanently?"), Some(Reason::Delete));
        assert_eq!(ask("Möchten Sie die Datei löschen?"), Some(Reason::Delete));
        assert_eq!(ask("Settings saved"), None);
        assert_eq!(
            classify(
                Act::Press,
                &Subject {
                    role: "button",
                    names: &["Open"],
                    secure: false,
                    context: "Delete everything",
                }
            ),
            None
        );
    }

    #[test]
    fn typing_into_a_password_or_secure_field_is_entering_credentials() {
        let typed = |role, names: &[&str], secure| {
            classify(
                Act::Type,
                &Subject {
                    role,
                    names,
                    secure,
                    context: "",
                },
            )
        };
        assert_eq!(
            typed("text_field", &["Name"], true),
            Some(Reason::Credentials)
        );
        assert_eq!(
            typed("text_field", &["Passwort"], false),
            Some(Reason::Credentials)
        );
        assert_eq!(
            typed("text_field", &["Security code"], false),
            Some(Reason::Credentials)
        );
        assert_eq!(typed("text_field", &["Subject"], false), None);
    }

    #[test]
    fn enter_in_a_compose_field_sends_but_enter_in_a_search_does_not() {
        let enter = |name: &str| {
            classify(
                Act::Submit,
                &Subject {
                    role: "text_field",
                    names: &[name],
                    secure: false,
                    context: "",
                },
            )
        };
        assert_eq!(enter("Message #general"), Some(Reason::Send));
        assert_eq!(enter("Nachricht schreiben"), Some(Reason::Send));
        assert_eq!(enter("Search messages"), None);
        assert_eq!(enter("Name"), None);
    }

    #[test]
    fn a_model_can_raise_a_risk_and_never_lower_one() {
        assert_eq!(raise(Some(Reason::Delete), None), Some(Reason::Delete));
        assert_eq!(
            raise(Some(Reason::Delete), Some(Reason::Send)),
            Some(Reason::Delete)
        );
        assert_eq!(raise(None, Some(Reason::Send)), Some(Reason::Send));
    }

    #[test]
    fn a_confirmation_is_bound_to_its_action_target_and_text() {
        let what = describe(Reason::Send, "button", &["Send"], "Mail");
        let hash = binding("computer_act", "click", &what, None);
        let args = json!({ "confirm": hash, "confirm_what": what });
        let given = confirmation(&args);
        assert!(given.is_some());
        assert!(gate(given, Reason::Send, "computer_act", "click", &what, None).is_ok());

        let other = describe(Reason::Send, "button", &["Send"], "Slack");
        for (action, target, text) in [
            ("double_click", what.as_str(), None),
            ("click", other.as_str(), None),
            ("click", what.as_str(), Some("hello")),
        ] {
            let error = gate(given, Reason::Send, "computer_act", action, target, text)
                .expect_err("replayed for another action");
            assert_eq!(error.code, code::CONFIRMATION_REQUIRED);
        }
        let error = gate(given, Reason::Send, "browser_act", "click", &what, None)
            .expect_err("another tool");
        assert_eq!(error.code, code::CONFIRMATION_REQUIRED);
    }

    #[test]
    fn a_refusal_names_the_confirmation_to_send_back() {
        let what = describe(Reason::Delete, "button", &["Delete"], "Files");
        let error = gate(None, Reason::Delete, "computer_act", "click", &what, None)
            .expect_err("needs confirmation");
        let details = error.details.expect("details");
        assert_eq!(
            details[CONFIRM],
            binding("computer_act", "click", &what, None)
        );
        assert_eq!(details[CONFIRM_WHAT], what);
        assert_eq!(details["reason"], "delete");
    }

    #[test]
    fn only_a_call_with_a_confirm_is_per_action() {
        assert!(is_per_action("computer_act", &json!({ "confirm": "abc" })));
        assert!(is_per_action("browser_act", &json!({ "confirm": "abc" })));
        assert!(!is_per_action("computer_act", &json!({ "confirm": " " })));
        assert!(!is_per_action("computer_act", &json!({})));
        assert!(!is_per_action("email_send", &json!({ "confirm": "abc" })));
    }

    fn ask(args: Value) -> String {
        ask_message(&args).expect("message")
    }

    #[test]
    fn the_owner_sees_the_text_a_batch_types() {
        let message = ask(json!({
            "confirm_what": "step 2: send a message - button \"Send\"",
            "actions": [
                { "action": "type", "ref": "e3", "text": "hi\nthere" },
                { "action": "click", "ref": "e4" },
            ],
        }));
        assert!(message.ends_with("It types: \"hi there\"."), "{message}");
    }

    #[test]
    fn a_computer_call_shows_what_it_types_and_a_long_text_is_clipped() {
        let long = "a".repeat(TYPED_CHARS + 50);
        let message = ask(json!({
            "confirm_what": "send",
            "action": "paste",
            "text": long,
        }));
        assert!(
            message.contains(&format!("\"{}…\"", "a".repeat(TYPED_CHARS))),
            "{message}"
        );
        assert!(!message.contains(&"a".repeat(TYPED_CHARS + 1)));
    }

    #[test]
    fn a_secret_shows_only_its_name() {
        let message = ask(json!({
            "confirm_what": "enter credentials",
            "action": "type",
            "text": "{{secret:VPN}}",
        }));
        assert!(message.contains("{{secret:VPN}}"), "{message}");
    }

    #[test]
    fn a_call_that_types_nothing_keeps_its_line() {
        for args in [
            json!({ "confirm_what": "send", "action": "click" }),
            json!({ "confirm_what": "send", "action": "key", "text": "Enter" }),
            json!({ "confirm_what": "send", "actions": [{ "action": "click", "ref": "e4" }] }),
        ] {
            assert_eq!(
                ask(args),
                "The bot wants to take an action that cannot be undone: send."
            );
        }
    }

    #[test]
    fn the_owner_sees_the_target_on_one_line() {
        let message = ask_message(&json!({ "confirm_what": "send a message\n- button \"Send\"" }))
            .expect("message");
        assert!(!message.contains('\n'));
        assert!(message.contains("button"));
    }
}
