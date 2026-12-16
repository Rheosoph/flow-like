//! Warm-ups a host starts while the model is still writing a call: preparation without visible
//! effects, detached from the turn, at most one per resource at a time and each bounded in time.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use flow_like_types::tokio;

const MAX_TRACKED: usize = 1024;

/// When each resource was last warmed. A key warmed within the cooldown is not warmed again, and
/// a warm-up never outlives the cooldown, so one runs per key at a time.
pub struct WarmLedger {
    cooldown: Duration,
    started: Mutex<HashMap<String, Instant>>,
}

impl WarmLedger {
    pub fn new(cooldown: Duration) -> Self {
        Self {
            cooldown,
            started: Mutex::new(HashMap::new()),
        }
    }

    /// Whether `key` may be warmed now; a granted claim holds it for the cooldown.
    pub fn claim(&self, key: &str) -> bool {
        self.claim_at(key, Instant::now())
    }

    fn claim_at(&self, key: &str, now: Instant) -> bool {
        let mut started = self.started.lock().unwrap_or_else(PoisonError::into_inner);
        let fresh = |at: &Instant| now.saturating_duration_since(*at) < self.cooldown;
        if started.get(key).is_some_and(fresh) {
            return false;
        }
        if started.len() >= MAX_TRACKED {
            started.retain(|_, at| fresh(at));
            if started.len() >= MAX_TRACKED {
                return false;
            }
        }
        started.insert(key.to_owned(), now);
        true
    }

    /// Runs `warm` on its own task unless `key` is claimed, stopping it after `limit` (at most
    /// the cooldown). `false` when nothing was started: the key is warm or warming, or there is
    /// no runtime to run it on.
    pub fn spawn<F>(&self, key: &str, limit: Duration, warm: F) -> bool
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return false;
        };
        if !self.claim(key) {
            return false;
        }
        let limit = limit.min(self.cooldown);
        let key = key.to_owned();
        runtime.spawn(async move {
            if tokio::time::timeout(limit, warm).await.is_err() {
                tracing::debug!(key, ?limit, "Warm-up stopped at its time limit");
            }
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_TRACKED, WarmLedger};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn a_key_is_warmed_once_per_cooldown() {
        let ledger = WarmLedger::new(Duration::from_secs(60));
        let now = Instant::now();
        assert!(ledger.claim_at("app:event", now));
        assert!(!ledger.claim_at("app:event", now + Duration::from_secs(59)));
        assert!(ledger.claim_at("other", now));
        assert!(ledger.claim_at("app:event", now + Duration::from_secs(60)));
    }

    #[test]
    fn a_full_ledger_drops_expired_keys_and_refuses_while_every_key_is_fresh() {
        let ledger = WarmLedger::new(Duration::from_secs(10));
        let now = Instant::now();
        for index in 0..MAX_TRACKED {
            assert!(ledger.claim_at(&format!("k{index}"), now));
        }
        assert!(!ledger.claim_at("late", now + Duration::from_secs(1)));
        assert!(ledger.claim_at("late", now + Duration::from_secs(11)));
    }

    #[test]
    fn without_a_runtime_nothing_is_started_or_claimed() {
        let ledger = WarmLedger::new(Duration::from_secs(60));
        assert!(!ledger.spawn("key", Duration::from_secs(1), async {}));
        assert!(ledger.claim("key"));
    }

    #[tokio::test]
    async fn concurrent_warm_ups_of_one_key_start_once_and_stop_at_the_limit() {
        let ledger = WarmLedger::new(Duration::from_secs(60));
        let started = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));
        let warm = || {
            let (started, finished) = (started.clone(), finished.clone());
            async move {
                started.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(5)).await;
                finished.fetch_add(1, Ordering::SeqCst);
            }
        };
        assert!(ledger.spawn("key", Duration::from_millis(20), warm()));
        assert!(!ledger.spawn("key", Duration::from_millis(20), warm()));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert_eq!(finished.load(Ordering::SeqCst), 0);
    }
}
