//! The thinking level of a bot turn: the user's own pick (or the bot's default) is the anchor, and
//! the triage may move it one step. Where the provider takes the level as a per-message change
//! (first-party Claude) it follows the triage at no cost. Everywhere else it is part of the
//! request, so it changes only while the conversation's prompt cache is cold anyway.

use flow_like_model_provider::history::HistoryThinking;
use flow_like_types::bot_tool_trail::LastTurn;

use super::turn_hints::TurnEffort;

/// A provider's prompt cache lives at least this long after a request.
pub const WARM_WINDOW_MS: i64 = 5 * 60 * 1_000;

/// Where the level a turn sent came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffortSource {
    Anchor,
    Triage,
    Late,
    LateNextRound,
    KeptWarmCache,
}

impl EffortSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anchor => "anchor",
            Self::Triage => "triage",
            Self::Late => "late",
            Self::LateNextRound => "late_next_round",
            Self::KeptWarmCache => "kept_warm_cache",
        }
    }
}

/// What a host knows of the conversation's earlier model requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationEffort {
    /// The turn opens the conversation: no cache of its own exists yet.
    pub fresh: bool,
    pub last: Option<LastTurn>,
}

/// The three levels a triage can pick, in order.
pub const LEVELS: [HistoryThinking; 3] = [
    HistoryThinking::Low,
    HistoryThinking::Mid,
    HistoryThinking::High,
];

fn rank(level: HistoryThinking) -> Option<usize> {
    LEVELS.iter().position(|candidate| *candidate == level)
}

pub fn from_triage(effort: TurnEffort) -> HistoryThinking {
    match effort {
        TurnEffort::Low => HistoryThinking::Low,
        TurnEffort::Medium => HistoryThinking::Mid,
        TurnEffort::High => HistoryThinking::High,
    }
}

pub fn from_receipt(level: &str) -> Option<HistoryThinking> {
    match level {
        "off" => Some(HistoryThinking::Off),
        "low" => Some(HistoryThinking::Low),
        "mid" => Some(HistoryThinking::Mid),
        "high" => Some(HistoryThinking::High),
        _ => None,
    }
}

/// `wanted` moved to within one step of `anchor`. Off never moves: the turn thinks on no level.
pub fn clamp(anchor: HistoryThinking, wanted: HistoryThinking) -> HistoryThinking {
    match (rank(anchor), rank(wanted)) {
        (Some(anchor), Some(wanted)) => {
            LEVELS[wanted.clamp(anchor.saturating_sub(1), (anchor + 1).min(LEVELS.len() - 1))]
        }
        _ => anchor,
    }
}

pub fn name(level: HistoryThinking) -> &'static str {
    match level {
        HistoryThinking::Off => "off",
        HistoryThinking::Low => "low",
        HistoryThinking::Mid => "mid",
        HistoryThinking::High => "high",
    }
}

/// The string a per-message effort change carries.
pub fn message_effort(level: HistoryThinking) -> Option<&'static str> {
    match level {
        HistoryThinking::Off => None,
        HistoryThinking::Low => Some("low"),
        HistoryThinking::Mid => Some("medium"),
        HistoryThinking::High => Some("high"),
    }
}

/// The level a request body names for a provider that takes it only there: the triage's level
/// while the cache is cold, the level the conversation last used while it is warm, and the
/// anchor when nothing says which. A triage that did not arrive means the anchor.
pub fn body_level(
    anchor: HistoryThinking,
    triage: Option<TurnEffort>,
    conversation: &ConversationEffort,
    now_ms: i64,
) -> (HistoryThinking, EffortSource) {
    let wanted = triage.map_or(anchor, |triage| clamp(anchor, from_triage(triage)));
    let followed = if wanted == anchor {
        EffortSource::Anchor
    } else {
        EffortSource::Triage
    };
    if anchor == HistoryThinking::Off || conversation.fresh {
        return (wanted, followed);
    }
    match conversation
        .last
        .as_ref()
        .and_then(|last| Some((last.at_ms, from_receipt(&last.level)?)))
    {
        Some((at_ms, _)) if now_ms.saturating_sub(at_ms) > WARM_WINDOW_MS => (wanted, followed),
        Some((_, kept)) => (clamp(anchor, kept), EffortSource::KeptWarmCache),
        None => (anchor, EffortSource::Anchor),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HistoryThinking::{High, Low, Mid, Off};

    fn last(at_ms: i64, level: &str) -> ConversationEffort {
        ConversationEffort {
            fresh: false,
            last: Some(LastTurn {
                at_ms,
                level: level.into(),
            }),
        }
    }

    #[test]
    fn the_triage_moves_the_anchor_one_step_at_most() {
        let table = [
            (Low, Low, Low),
            (Low, Mid, Mid),
            (Low, High, Mid),
            (Mid, Low, Low),
            (Mid, Mid, Mid),
            (Mid, High, High),
            (High, Low, Mid),
            (High, Mid, Mid),
            (High, High, High),
            (Off, High, Off),
            (Off, Low, Off),
        ];
        for (anchor, wanted, expected) in table {
            assert_eq!(clamp(anchor, wanted), expected, "{anchor:?} {wanted:?}");
        }
    }

    #[test]
    fn a_cold_conversation_follows_the_triage_and_a_warm_one_keeps_its_level() {
        let now = 10 * WARM_WINDOW_MS;
        let cold = last(now - WARM_WINDOW_MS - 1, "low");
        let warm = last(now - 1_000, "low");
        let raised = last(now - 1_000, "mid");
        let medium = Some(TurnEffort::Medium);
        assert_eq!(
            body_level(Low, medium, &cold, now),
            (Mid, EffortSource::Triage)
        );
        assert_eq!(
            body_level(Low, medium, &warm, now),
            (Low, EffortSource::KeptWarmCache)
        );
        assert_eq!(
            body_level(Low, Some(TurnEffort::Low), &raised, now),
            (Mid, EffortSource::KeptWarmCache),
            "a warm conversation keeps the level it ran at even when the triage agrees with the anchor"
        );
        assert_eq!(
            body_level(Low, None, &raised, now),
            (Mid, EffortSource::KeptWarmCache)
        );
        assert_eq!(
            body_level(Low, Some(TurnEffort::High), &raised, now),
            (Mid, EffortSource::KeptWarmCache),
            "the level the warm conversation used last stays"
        );
        assert_eq!(
            body_level(High, Some(TurnEffort::Low), &warm, now),
            (Mid, EffortSource::KeptWarmCache),
            "a kept level still sits within one step of the new pick"
        );
    }

    #[test]
    fn a_conversation_that_cannot_be_dated_keeps_the_anchor() {
        let unknown = ConversationEffort {
            fresh: false,
            last: None,
        };
        let fresh = ConversationEffort {
            fresh: true,
            last: None,
        };
        assert_eq!(
            body_level(Low, Some(TurnEffort::High), &unknown, 0),
            (Low, EffortSource::Anchor)
        );
        assert_eq!(
            body_level(Low, Some(TurnEffort::High), &fresh, 0),
            (Mid, EffortSource::Triage)
        );
        assert_eq!(
            body_level(Low, None, &fresh, 0),
            (Low, EffortSource::Anchor),
            "a triage that did not arrive means the anchor"
        );
        assert_eq!(
            body_level(Off, Some(TurnEffort::High), &fresh, 0),
            (Off, EffortSource::Anchor)
        );
    }

    #[test]
    fn receipts_name_levels_the_way_history_does() {
        for level in [Off, Low, Mid, High] {
            let serialized = serde_json::to_value(level).unwrap();
            assert_eq!(serialized.as_str(), Some(name(level)));
            assert_eq!(from_receipt(name(level)), Some(level));
        }
        assert_eq!(from_receipt("extreme"), None);
        assert_eq!(message_effort(Mid), Some("medium"));
        assert_eq!(message_effort(Off), None);
    }
}
