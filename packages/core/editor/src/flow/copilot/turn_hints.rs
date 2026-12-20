//! What the turn's triage call learns while the reply already runs. The triage never holds the
//! first model request: the loop reads whatever has arrived at each round boundary, and hints
//! that arrive late reach the model as an appended note, never as a change to an earlier message.

use std::sync::Arc;
use std::time::Instant;

use flow_like_types::tokio::sync::watch;
use serde::{Deserialize, Serialize};

/// How hard the model should think on this turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEffort {
    Low,
    Medium,
    High,
}

impl TurnEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hints {
    pub effort: Option<TurnEffort>,
    /// Tools the turn will probably call first, for read-only prefetch.
    pub likely_tools: Vec<String>,
    /// Context that arrived after the first request was sent: the loop appends each entry once,
    /// as a note after the newest tool results.
    pub late_context: Vec<String>,
    /// The tool the triage expects first and how likely it is, whatever the likelihood.
    pub first_tool: Option<(String, f64)>,
    /// The tool the turn warmed from the triage's prediction.
    pub warmed: Option<String>,
    /// When the triage's answer arrived; `None` for a turn without one.
    pub arrived_at: Option<Instant>,
    /// The triage has finished; nothing more will arrive this turn.
    pub settled: bool,
}

/// Shared between the triage that writes and the loop that reads. Cloning shares the same hints.
#[derive(Clone)]
pub struct TurnHints {
    hints: Arc<watch::Sender<Hints>>,
    created: Instant,
}

impl Default for TurnHints {
    fn default() -> Self {
        Self::new()
    }
}

impl TurnHints {
    pub fn new() -> Self {
        Self {
            hints: Arc::new(watch::Sender::new(Hints::default())),
            created: Instant::now(),
        }
    }

    /// Hints already settled, for a turn that runs without triage.
    pub fn settled(hints: Hints) -> Self {
        let shared = Self::new();
        shared.settle(hints);
        shared
    }

    /// Publishes the triage result and closes the hints for this turn.
    pub fn settle(&self, hints: Hints) {
        self.merge(hints, true);
    }

    /// Publishes what the triage knows so far while more is still coming, such as a skill
    /// ranking that follows a topic change.
    pub fn publish(&self, hints: Hints) {
        self.merge(hints, false);
    }

    fn merge(&self, hints: Hints, settled: bool) {
        self.hints.send_modify(|current| {
            let mut late_context = std::mem::take(&mut current.late_context);
            late_context.extend(hints.late_context);
            *current = Hints {
                late_context,
                warmed: current.warmed.take(),
                arrived_at: current.arrived_at.or(hints.arrived_at),
                settled: settled || current.settled,
                ..hints
            };
        });
    }

    pub fn current(&self) -> Hints {
        self.hints.borrow().clone()
    }

    /// Records the tool the turn warmed from the triage.
    pub fn note_warmed(&self, tool: String) {
        self.hints
            .send_modify(|current| current.warmed = Some(tool));
    }

    /// Milliseconds from the turn's start until the triage answered, if it did.
    pub fn arrived_ms(&self) -> Option<u64> {
        let arrived = self.hints.borrow().arrived_at?;
        Some(
            arrived
                .saturating_duration_since(self.created)
                .as_millis()
                .min(u128::from(u64::MAX)) as u64,
        )
    }

    pub fn effort(&self) -> Option<TurnEffort> {
        self.hints.borrow().effort
    }

    /// Takes the late context that has not reached the model yet.
    pub fn take_late_context(&self) -> Vec<String> {
        let mut taken = Vec::new();
        self.hints.send_if_modified(|current| {
            taken = std::mem::take(&mut current.late_context);
            !taken.is_empty()
        });
        taken
    }

    /// Waits at most `within` for the triage to settle, and returns what is known by then.
    pub async fn wait_settled(&self, within: std::time::Duration) -> Hints {
        let mut receiver = self.hints.subscribe();
        let _ =
            flow_like_types::tokio::time::timeout(within, receiver.wait_for(|hints| hints.settled))
                .await;
        self.current()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn late_context_is_taken_once() {
        let hints = TurnHints::new();
        hints.settle(Hints {
            effort: Some(TurnEffort::Low),
            late_context: vec!["skills".into()],
            ..Hints::default()
        });
        assert_eq!(hints.effort(), Some(TurnEffort::Low));
        assert_eq!(hints.take_late_context(), vec!["skills".to_string()]);
        assert!(hints.take_late_context().is_empty());
        assert!(hints.current().settled);
    }

    #[tokio::test]
    async fn waiting_returns_what_is_known_at_the_deadline() {
        let hints = TurnHints::new();
        let known = hints.wait_settled(Duration::from_millis(5)).await;
        assert!(!known.settled);
        let writer = hints.clone();
        tokio::spawn(async move {
            writer.settle(Hints {
                likely_tools: vec!["web_search".into()],
                ..Hints::default()
            });
        });
        let known = hints.wait_settled(Duration::from_secs(5)).await;
        assert!(known.settled);
        assert_eq!(known.likely_tools, vec!["web_search".to_string()]);
    }

    #[tokio::test]
    async fn published_hints_stay_open_and_keep_their_late_context_until_taken() {
        let hints = TurnHints::new();
        hints.publish(Hints {
            effort: Some(TurnEffort::High),
            late_context: vec!["first".into()],
            ..Hints::default()
        });
        assert_eq!(hints.effort(), Some(TurnEffort::High));
        assert!(!hints.wait_settled(Duration::from_millis(5)).await.settled);
        hints.settle(Hints {
            effort: Some(TurnEffort::High),
            late_context: vec!["second".into()],
            ..Hints::default()
        });
        let known = hints.current();
        assert!(known.settled);
        assert_eq!(
            known.late_context,
            vec!["first".to_string(), "second".to_string()]
        );
        hints.publish(Hints::default());
        assert!(hints.current().settled);
    }
}
