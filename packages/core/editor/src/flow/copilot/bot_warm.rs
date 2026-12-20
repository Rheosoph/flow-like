//! What a bot's next turn reuses from a warm-up that cost no model tokens: a host warms when the
//! person starts typing or speaking, the turn's own preparation takes what was warmed and says so.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// A warm-up older than this is not credited to a turn: whatever it opened has aged out or the
/// person did not send.
const REUSE_WINDOW: Duration = Duration::from_secs(10 * 60);
const MAX_ENTRIES: usize = 256;

static WARMED: LazyLock<Mutex<HashMap<(String, &'static str), Instant>>> =
    LazyLock::new(Default::default);

/// Records that `item` of the turn identified by `key` was prepared ahead of it.
pub fn note_warmed(key: &str, item: &'static str) {
    let mut warmed = WARMED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    warmed.retain(|_, at| at.elapsed() < REUSE_WINDOW);
    if warmed.len() >= MAX_ENTRIES
        && let Some(oldest) = warmed
            .iter()
            .min_by_key(|(_, at)| **at)
            .map(|(entry, _)| entry.clone())
    {
        warmed.remove(&oldest);
    }
    warmed.insert((key.to_string(), item), Instant::now());
}

/// Whether `item` was warmed for `key` and the turn now reuses it. A warm-up is credited once.
pub fn take_used(key: &str, item: &'static str) -> bool {
    WARMED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&(key.to_string(), item))
        .is_some_and(|at| at.elapsed() < REUSE_WINDOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_warm_up_is_credited_to_one_turn() {
        note_warmed("bot/a", "memory");
        assert!(take_used("bot/a", "memory"));
        assert!(!take_used("bot/a", "memory"));
    }

    #[test]
    fn another_conversation_or_item_takes_nothing() {
        note_warmed("bot/b", "memory");
        assert!(!take_used("bot/c", "memory"));
        assert!(!take_used("bot/b", "decision"));
        assert!(take_used("bot/b", "memory"));
    }
}
