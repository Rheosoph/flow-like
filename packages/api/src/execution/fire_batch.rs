//! Grouping of scheduled fires into shared executor invocations: which runs may share one, how
//! many, and in what order the groups are served.

use std::collections::HashMap;

/// Most runs one invocation carries, whatever the instance size.
pub const MAX_BATCH_RUNS: usize = 8;

/// Fires older than this are dropped: the occurrence is long past and the next one is due soon.
pub const STALE_FIRE_SECS: i64 = 30 * 60;

/// Memory every invocation needs for the runtime itself, before its first run.
const BASE_MEMORY_MB: u32 = 256;

/// Peak assumed for a run whose event has no learned peak yet.
const FALLBACK_PEAK_MB: u32 = 512;

/// Share of the instance a batch may plan to use; the watchdog cancels at 92%.
const USABLE_PERCENT: u32 = 80;

/// Headroom over a learned peak, since the next run may use more than the recent ones.
const PEAK_MARGIN_PERCENT: u32 = 125;

/// Whether a fire scheduled at `scheduled_time` (RFC 3339) is too old to run. A fire without a
/// readable time is never stale: its age is unknown.
pub fn is_stale(scheduled_time: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> bool {
    scheduled_time
        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
        .is_some_and(|time| {
            (now - time.with_timezone(&chrono::Utc)).num_seconds() > STALE_FIRE_SECS
        })
}

/// How many runs of the given learned peaks (`None` = not learned yet) one instance of
/// `memory_mb` carries. An unknown instance size carries one run.
pub fn batch_size(memory_mb: Option<u32>, peaks_mb: &[Option<u32>]) -> usize {
    let Some(memory) = memory_mb else {
        return 1;
    };
    let per_run = peaks_mb
        .iter()
        .map(|peak| {
            peak.map_or(FALLBACK_PEAK_MB, |peak| {
                peak.saturating_mul(PEAK_MARGIN_PERCENT) / 100
            })
        })
        .max()
        .unwrap_or(FALLBACK_PEAK_MB)
        .max(1);
    let usable = (memory / 100)
        .saturating_mul(USABLE_PERCENT)
        .saturating_sub(BASE_MEMORY_MB);
    ((usable / per_run) as usize).clamp(1, MAX_BATCH_RUNS)
}

/// A run ready for delivery and what grouping needs to know about it.
pub struct Staged<T> {
    pub tenant: String,
    pub target: String,
    pub memory_mb: Option<u32>,
    pub peak_mb: Option<u32>,
    pub item: T,
}

/// Groups runs by (tenant, target), cuts each group into batches of at most the size its
/// instance carries, and orders the batches round robin across tenants so one tenant's backlog
/// never delays another's first batch.
pub fn plan_batches<T>(runs: Vec<Staged<T>>) -> Vec<Vec<T>> {
    let mut order: Vec<(String, String)> = Vec::new();
    let mut groups: HashMap<(String, String), Vec<Staged<T>>> = HashMap::new();
    for run in runs {
        let key = (run.tenant.clone(), run.target.clone());
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(run);
    }

    let mut per_tenant: Vec<(String, std::collections::VecDeque<Vec<T>>)> = Vec::new();
    for key in order {
        let group = groups.remove(&key).unwrap_or_default();
        let peaks: Vec<Option<u32>> = group.iter().map(|run| run.peak_mb).collect();
        let size = batch_size(group.first().and_then(|run| run.memory_mb), &peaks);
        let mut batches: Vec<Vec<T>> = Vec::new();
        for run in group {
            let fits = batches.last().is_some_and(|batch| batch.len() < size);
            match batches.last_mut() {
                Some(batch) if fits => batch.push(run.item),
                _ => batches.push(vec![run.item]),
            }
        }
        match per_tenant.iter_mut().find(|(tenant, _)| *tenant == key.0) {
            Some((_, queue)) => queue.extend(batches),
            None => per_tenant.push((key.0, batches.into())),
        }
    }

    let mut ordered = Vec::new();
    loop {
        let mut took = false;
        for (_, queue) in per_tenant.iter_mut() {
            if let Some(batch) = queue.pop_front() {
                ordered.push(batch);
                took = true;
            }
        }
        if !took {
            return ordered;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};

    fn run(tenant: &str, target: &str, memory: Option<u32>, id: u32) -> Staged<u32> {
        Staged {
            tenant: tenant.into(),
            target: target.into(),
            memory_mb: memory,
            peak_mb: None,
            item: id,
        }
    }

    #[test]
    fn size_follows_instance_memory_and_learned_peaks() {
        assert_eq!(batch_size(None, &[None]), 1);
        assert_eq!(batch_size(Some(1024), &[None]), 1);
        assert_eq!(batch_size(Some(2048), &[None, None]), 2);
        assert_eq!(batch_size(Some(4096), &[None]), 5);
        assert_eq!(batch_size(Some(4096), &[Some(100), Some(120)]), 8);
        assert_eq!(batch_size(Some(4096), &[Some(100), Some(1500)]), 1);
        assert_eq!(batch_size(Some(10240), &[Some(10)]), MAX_BATCH_RUNS);
    }

    #[test]
    fn one_tenant_fills_batches_up_to_the_instance_size() {
        let runs = (0..7)
            .map(|i| run("a", "fn-small", Some(2048), i))
            .collect();
        let batches = plan_batches(runs);
        assert_eq!(
            batches.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![2, 2, 2, 1]
        );
    }

    #[test]
    fn batches_never_mix_tenants_or_targets() {
        let runs = vec![
            run("a", "fn-small", Some(4096), 1),
            run("b", "fn-small", Some(4096), 2),
            run("a", "fn-max", Some(4096), 3),
            run("a", "fn-small", Some(4096), 4),
        ];
        let batches = plan_batches(runs);
        assert_eq!(batches.len(), 3);
        assert!(batches.contains(&vec![1, 4]));
        assert!(batches.contains(&vec![2]));
        assert!(batches.contains(&vec![3]));
    }

    #[test]
    fn tenants_are_served_round_robin() {
        let mut runs = Vec::new();
        for i in 0..4 {
            runs.push(run("big", "f", Some(1024), i));
        }
        runs.push(run("small", "f", Some(1024), 100));
        let batches = plan_batches(runs);
        assert_eq!(batches[0], vec![0]);
        assert_eq!(batches[1], vec![100]);
        assert_eq!(batches.len(), 5);
    }

    #[test]
    fn stale_fires_are_dropped_and_unknown_ages_kept() {
        let now = Utc::now();
        let old = (now - Duration::minutes(31)).to_rfc3339();
        let recent = (now - Duration::minutes(5)).to_rfc3339();
        assert!(is_stale(Some(&old), now));
        assert!(!is_stale(Some(&recent), now));
        assert!(!is_stale(None, now));
        assert!(!is_stale(Some("<aws.scheduler.scheduled-time>"), now));
    }
}
