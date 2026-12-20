//! Which of a run's log rows reach the per-run log table.
//!
//! A hosted run nobody started from the editor keeps its full table only when
//! something went wrong. Rows are held back until the run's outcome is known:
//! the first warning, a run that did not succeed, or too many rows or bytes to
//! hold release everything buffered so far and later flushes write as usual. A run
//! that finishes cleanly writes no table; its summary still counts every row.

use super::RunStatus;
use super::{LogLevel, log::LogMessage};

/// Rows held in memory before a run is treated as noisy and written in full.
pub const MAX_DEFERRED_LOGS: usize = 2_000;
/// Message bytes held in memory before a run is written in full, so large messages cannot
/// outgrow a small instance.
pub const MAX_DEFERRED_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogRetention {
    #[default]
    Full,
    /// Keep the table only for a run with a warning or worse, or that did not succeed.
    OnIssues,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LogRetentionState {
    pub retention: LogRetention,
    buffered: Vec<LogMessage>,
    buffered_bytes: usize,
    released: bool,
    not_kept: u64,
}

impl LogRetentionState {
    /// Rows not written because the run stayed quiet.
    pub fn not_kept(&self) -> u64 {
        self.not_kept
    }

    pub fn reset(&mut self) {
        self.buffered.clear();
        self.buffered_bytes = 0;
        self.released = false;
        self.not_kept = 0;
    }

    /// The rows to write now out of `fresh`, which is oldest first.
    pub fn settle(
        &mut self,
        fresh: Vec<LogMessage>,
        highest: LogLevel,
        finalize: bool,
        status: &RunStatus,
    ) -> Vec<LogMessage> {
        if self.retention == LogRetention::Full || self.released {
            return fresh;
        }
        self.buffered_bytes += fresh.iter().map(|row| row.message.len()).sum::<usize>();
        self.buffered.extend(fresh);
        let unsuccessful = finalize && !matches!(status, RunStatus::Success);
        let too_much =
            self.buffered.len() > MAX_DEFERRED_LOGS || self.buffered_bytes > MAX_DEFERRED_BYTES;
        if highest >= LogLevel::Warn || unsuccessful || too_much {
            self.released = true;
            self.buffered_bytes = 0;
            return std::mem::take(&mut self.buffered);
        }
        if finalize {
            self.not_kept = self.buffered.len() as u64;
            self.buffered.clear();
            self.buffered_bytes = 0;
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(count: usize, level: LogLevel) -> Vec<LogMessage> {
        (0..count)
            .map(|i| LogMessage::new(&format!("row {i}"), level, None))
            .collect()
    }

    fn quiet() -> LogRetentionState {
        LogRetentionState {
            retention: LogRetention::OnIssues,
            ..Default::default()
        }
    }

    #[test]
    fn a_clean_run_writes_nothing_and_counts_what_it_dropped() {
        let mut state = quiet();
        assert!(
            state
                .settle(
                    rows(3, LogLevel::Info),
                    LogLevel::Info,
                    false,
                    &RunStatus::Running
                )
                .is_empty()
        );
        let written = state.settle(
            rows(2, LogLevel::Debug),
            LogLevel::Info,
            true,
            &RunStatus::Success,
        );
        assert!(written.is_empty());
        assert_eq!(state.not_kept(), 5);
    }

    #[test]
    fn a_warning_releases_everything_buffered() {
        let mut state = quiet();
        state.settle(
            rows(3, LogLevel::Info),
            LogLevel::Info,
            false,
            &RunStatus::Running,
        );
        let written = state.settle(
            rows(1, LogLevel::Warn),
            LogLevel::Warn,
            false,
            &RunStatus::Running,
        );
        assert_eq!(written.len(), 4);
        let later = state.settle(
            rows(2, LogLevel::Info),
            LogLevel::Warn,
            true,
            &RunStatus::Success,
        );
        assert_eq!(later.len(), 2);
        assert_eq!(state.not_kept(), 0);
    }

    #[test]
    fn a_failed_or_stopped_run_keeps_its_rows() {
        for status in [RunStatus::Failed, RunStatus::Stopped] {
            let mut state = quiet();
            let written = state.settle(rows(4, LogLevel::Info), LogLevel::Info, true, &status);
            assert_eq!(written.len(), 4);
            assert_eq!(state.not_kept(), 0);
        }
    }

    #[test]
    fn a_noisy_run_is_released_at_the_buffer_cap() {
        let mut state = quiet();
        let written = state.settle(
            rows(MAX_DEFERRED_LOGS + 1, LogLevel::Info),
            LogLevel::Info,
            false,
            &RunStatus::Running,
        );
        assert_eq!(written.len(), MAX_DEFERRED_LOGS + 1);
    }

    #[test]
    fn a_run_with_large_messages_is_released_at_the_byte_cap() {
        let mut state = quiet();
        let large = "x".repeat(MAX_DEFERRED_BYTES / 2 + 1);
        let row = || vec![LogMessage::new(&large, LogLevel::Info, None)];
        assert!(
            state
                .settle(row(), LogLevel::Info, false, &RunStatus::Running)
                .is_empty()
        );
        let written = state.settle(row(), LogLevel::Info, false, &RunStatus::Running);
        assert_eq!(written.len(), 2);
    }

    #[test]
    fn full_retention_passes_rows_through() {
        let mut state = LogRetentionState::default();
        let written = state.settle(
            rows(2, LogLevel::Info),
            LogLevel::Info,
            true,
            &RunStatus::Success,
        );
        assert_eq!(written.len(), 2);
    }
}
