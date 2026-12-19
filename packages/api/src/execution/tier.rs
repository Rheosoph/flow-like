//! Instance sizes for hosted runs: which tier a run starts on, how the platform learns it from
//! memory use, and how a tier maps to a backend's launch target.
//!
//! Everything here is pure. [`select_tier`] is the one function every dispatch backend calls;
//! each backend supplies its own [`TierTargets`] (tier id to function, queue or pool class).

use std::collections::HashMap;

use flow_like::hub::ExecutionTier;
use serde::{Deserialize, Serialize};

pub const DEFAULT_TIER: &str = "small";
pub const HEAVY_TIER: &str = "medium";
pub const TARGETS_ENV: &str = "EXECUTION_TIER_TARGETS";

pub const STEP_DOWN_RUNS: usize = 10;
pub const STEP_DOWN_HEADROOM: f64 = 0.6;
pub const NEAR_LIMIT: f64 = 0.85;
pub const SLOWDOWN_FACTOR: f64 = 2.0;
pub const HOLD_AFTER_SLOWDOWN_DAYS: i64 = 7;
const KEPT_RUNS: usize = 20;

/// Node categories whose nodes need a lot of memory; a board with one starts on [`HEAVY_TIER`].
const HEAVY_CATEGORY_PREFIXES: [&str; 6] = [
    "AI/ML",
    "Data/DataFusion",
    "Document/",
    "Image",
    "Audio",
    "Web/Browser",
];

pub fn is_heavy_category(category: &str) -> bool {
    HEAVY_CATEGORY_PREFIXES
        .iter()
        .any(|prefix| category.starts_with(prefix))
}

#[derive(Clone, Debug)]
pub struct TierTable {
    tiers: Vec<ExecutionTier>,
}

impl TierTable {
    pub fn new(tiers: Vec<ExecutionTier>) -> Self {
        let mut tiers = tiers;
        tiers.sort_by_key(|tier| tier.memory_mb);
        Self { tiers }
    }

    pub fn rank(&self, id: &str) -> Option<usize> {
        self.tiers.iter().position(|tier| tier.id == id)
    }

    pub fn memory_mb(&self, id: &str) -> Option<u32> {
        self.tiers
            .iter()
            .find(|tier| tier.id == id)
            .map(|tier| tier.memory_mb)
    }

    pub fn next_up(&self, id: &str) -> Option<&str> {
        let rank = self.rank(id)?;
        self.tiers.get(rank + 1).map(|tier| tier.id.as_str())
    }

    pub fn next_down(&self, id: &str) -> Option<&str> {
        let rank = self.rank(id)?;
        rank.checked_sub(1)
            .and_then(|rank| self.tiers.get(rank))
            .map(|tier| tier.id.as_str())
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.tiers.iter().map(|tier| tier.id.as_str())
    }

    fn resolve<'a>(&'a self, id: Option<&str>) -> Option<&'a ExecutionTier> {
        self.tiers.iter().find(|tier| Some(tier.id.as_str()) == id)
    }

    fn fallback(&self) -> Option<&ExecutionTier> {
        self.resolve(Some(DEFAULT_TIER))
            .or_else(|| self.tiers.first())
    }

    /// The tier at or below `cap`; an unknown cap allows every tier.
    fn clamp<'a>(&'a self, tier: &'a ExecutionTier, cap: &str) -> (&'a ExecutionTier, bool) {
        match (self.rank(&tier.id), self.rank(cap)) {
            (Some(rank), Some(cap_rank)) if rank > cap_rank => (&self.tiers[cap_rank], true),
            _ => (tier, false),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TierSource {
    Event,
    Learned,
    Hint,
    Default,
}

#[derive(Clone, Debug)]
pub struct TierInputs<'a> {
    pub event_tier: Option<&'a str>,
    pub learned_tier: Option<&'a str>,
    pub heavy_hint: bool,
    pub plan_cap: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TierSelection {
    pub tier: String,
    pub memory_mb: u32,
    pub source: TierSource,
    /// The wanted tier was larger than the plan allows.
    pub capped: bool,
}

/// Explicit event tier, then the tier learned for the event, then the static hint, then small;
/// never above the plan's cap.
pub fn select_tier(table: &TierTable, inputs: &TierInputs<'_>) -> Option<TierSelection> {
    let explicit = table
        .resolve(inputs.event_tier)
        .map(|tier| (tier, TierSource::Event));
    let learned = || {
        table
            .resolve(inputs.learned_tier)
            .map(|tier| (tier, TierSource::Learned))
    };
    let hinted = || {
        inputs
            .heavy_hint
            .then(|| table.resolve(Some(HEAVY_TIER)))
            .flatten()
            .map(|tier| (tier, TierSource::Hint))
    };
    let default = || table.fallback().map(|tier| (tier, TierSource::Default));
    let (wanted, source) = explicit.or_else(learned).or_else(hinted).or_else(default)?;
    let (tier, capped) = table.clamp(wanted, inputs.plan_cap);
    Some(TierSelection {
        tier: tier.id.clone(),
        memory_mb: tier.memory_mb,
        source,
        capped,
    })
}

/// A backend's mapping from tier id to its launch target (Lambda function name, queue, pool class).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct TierTargets(HashMap<String, String>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTarget {
    pub target: String,
    /// The tier the target actually serves; larger than the selection when it had no target of its own.
    pub tier: Option<String>,
}

impl TierTargets {
    pub fn new(targets: HashMap<String, String>) -> Self {
        Self(targets)
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::var(TARGETS_ENV).ok().as_deref())
    }

    pub fn parse(raw: Option<&str>) -> Self {
        raw.map(str::trim)
            .filter(|raw| !raw.is_empty())
            .and_then(|raw| match serde_json::from_str::<Self>(raw) {
                Ok(targets) => Some(targets),
                Err(error) => {
                    tracing::warn!(%error, "{TARGETS_ENV} is not a JSON object of tier to target");
                    None
                }
            })
            .unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The target for the selection: its own, else the smallest larger tier that has one, else
    /// the backend's `default_target` with no known tier.
    pub fn resolve(
        &self,
        table: &TierTable,
        selection: &TierSelection,
        default_target: &str,
    ) -> ResolvedTarget {
        let start = table.rank(&selection.tier).unwrap_or(0);
        table
            .ids()
            .skip(start)
            .find_map(|id| {
                self.0
                    .get(id)
                    .filter(|target| !target.trim().is_empty())
                    .map(|target| ResolvedTarget {
                        target: target.clone(),
                        tier: Some(id.to_string()),
                    })
            })
            .unwrap_or_else(|| ResolvedTarget {
                target: default_target.to_string(),
                tier: None,
            })
    }
}

/// The queue or topic a tiered backend publishes to: `base` for the default instance, else `base-tier`.
pub fn tiered_name(base: &str, tier: Option<&str>) -> String {
    match tier {
        Some(tier) => format!("{base}-{tier}"),
        None => base.to_string(),
    }
}

/// The tier and memory of a backend's fixed executor, from `EXECUTION_DEFAULT_TIER` or the
/// container limit in `EXECUTION_DEFAULT_MEMORY_MB`. A limit no tier has is recorded as memory only.
pub fn fixed_instance(
    table: &TierTable,
    tier: Option<&str>,
    memory_mb: Option<u32>,
) -> (Option<String>, Option<u32>) {
    let tier = tier.map(str::trim).filter(|tier| !tier.is_empty());
    match (tier, memory_mb) {
        (Some(tier), Some(limit)) => match table.memory_mb(tier) {
            Some(memory) if memory == limit => (Some(tier.to_string()), Some(memory)),
            _ => by_memory(table, limit),
        },
        (Some(tier), None) => (Some(tier.to_string()), table.memory_mb(tier)),
        (None, Some(limit)) => by_memory(table, limit),
        (None, None) => (None, None),
    }
}

fn by_memory(table: &TierTable, limit: u32) -> (Option<String>, Option<u32>) {
    let tier = table
        .ids()
        .find(|id| table.memory_mb(id) == Some(limit))
        .map(str::to_string);
    (tier, Some(limit))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RunSample {
    /// Set so a repeated terminal update of the same run is not counted twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub tier: String,
    pub peak_mb: Option<u32>,
    pub duration_ms: u64,
    pub ok: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    pub learned_tier: Option<String>,
    pub recent: Vec<RunSample>,
    pub ok_streak: u32,
    pub hold_until: Option<chrono::DateTime<chrono::Utc>>,
    /// Average duration of the runs that justified the last step down, until later runs confirm it.
    pub baseline_ms: Option<u64>,
    pub runs_since_step_down: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    OomRetry,
    LearnedUp,
    StepDown,
    StepUpSlow,
}

/// A tier change decided after a run, stored on the run for the run log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TierChange {
    pub kind: ChangeKind,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_run_id: Option<String>,
}

impl TierChange {
    fn new(kind: ChangeKind, from: &str, to: &str) -> Self {
        Self {
            kind,
            from: from.to_string(),
            to: to.to_string(),
            peak_mb: None,
            runs: None,
            retry_run_id: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Succeeded,
    MemoryExhausted,
    /// Failed or timed out without a clean memory report.
    Failed,
}

fn peak_fraction(sample: &RunSample, table: &TierTable) -> Option<f64> {
    let limit = table.memory_mb(&sample.tier)?;
    Some(f64::from(sample.peak_mb?) / f64::from(limit))
}

impl Profile {
    /// The tier a run of this event would use without an explicit event tier.
    pub fn learned(&self) -> Option<&str> {
        self.learned_tier.as_deref()
    }

    fn set_learned(&mut self, tier: &str) {
        self.learned_tier = Some(tier.to_string());
        self.ok_streak = 0;
        self.baseline_ms = None;
        self.runs_since_step_down = 0;
    }

    /// Folds one finished run in and returns the tier change it caused, if any.
    pub fn record(
        &mut self,
        table: &TierTable,
        sample: RunSample,
        outcome: RunOutcome,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Option<TierChange> {
        let tier = sample.tier.clone();
        let peak = sample.peak_mb;
        let near_limit =
            peak_fraction(&sample, table).is_some_and(|fraction| fraction >= NEAR_LIMIT);
        let duration_ms = sample.duration_ms;
        self.recent.push(sample);
        if self.recent.len() > KEPT_RUNS {
            self.recent.remove(0);
        }

        let exhausted = outcome == RunOutcome::MemoryExhausted;
        if exhausted || (outcome == RunOutcome::Failed && near_limit) {
            let up = table.next_up(&tier)?.to_string();
            self.set_learned(&up);
            let kind = if exhausted {
                ChangeKind::OomRetry
            } else {
                ChangeKind::LearnedUp
            };
            let mut change = TierChange::new(kind, &tier, &up);
            change.peak_mb = peak;
            return Some(change);
        }
        if outcome != RunOutcome::Succeeded {
            self.ok_streak = 0;
            return None;
        }

        if let Some(baseline) = self.baseline_ms {
            self.runs_since_step_down += 1;
            if baseline > 0 && duration_ms as f64 > baseline as f64 * SLOWDOWN_FACTOR {
                let up = table.next_up(&tier)?.to_string();
                self.set_learned(&up);
                self.hold_until = Some(now + chrono::Duration::days(HOLD_AFTER_SLOWDOWN_DAYS));
                return Some(TierChange::new(ChangeKind::StepUpSlow, &tier, &up));
            }
            if self.runs_since_step_down as usize >= STEP_DOWN_RUNS {
                self.baseline_ms = None;
            }
        }

        let lower = table.next_down(&tier).map(str::to_string);
        let fits = lower
            .as_ref()
            .and_then(|lower| table.memory_mb(lower))
            .is_some_and(|lower_mb| {
                peak.is_some_and(|peak| f64::from(peak) <= f64::from(lower_mb) * STEP_DOWN_HEADROOM)
            });
        if !fits {
            self.ok_streak = 0;
            return None;
        }
        self.ok_streak += 1;
        let held = self.hold_until.is_some_and(|until| until > now);
        if (self.ok_streak as usize) < STEP_DOWN_RUNS || held {
            return None;
        }
        let lower = lower?;
        let window: Vec<&RunSample> = self.recent.iter().rev().take(STEP_DOWN_RUNS).collect();
        let baseline = window.iter().map(|sample| sample.duration_ms).sum::<u64>()
            / window.len().max(1) as u64;
        let peak_mb = window.iter().filter_map(|sample| sample.peak_mb).max();
        self.set_learned(&lower);
        self.baseline_ms = Some(baseline);
        let mut change = TierChange::new(ChangeKind::StepDown, &tier, &lower);
        change.peak_mb = peak_mb;
        change.runs = Some(STEP_DOWN_RUNS as u32);
        Some(change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> TierTable {
        TierTable::new(flow_like::hub::default_execution_tiers())
    }

    fn inputs<'a>(cap: &'a str) -> TierInputs<'a> {
        TierInputs {
            event_tier: None,
            learned_tier: None,
            heavy_hint: false,
            plan_cap: cap,
        }
    }

    fn ok(tier: &str, peak: u32, duration_ms: u64) -> RunSample {
        RunSample {
            run_id: None,
            tier: tier.into(),
            peak_mb: Some(peak),
            duration_ms,
            ok: true,
        }
    }

    #[test]
    fn automatic_starts_small_then_hint_then_learned_then_event() {
        let table = table();
        let pick = |inputs: &TierInputs| select_tier(&table, inputs).unwrap();
        assert_eq!(pick(&inputs("max")).tier, "small");
        let hinted = TierInputs {
            heavy_hint: true,
            ..inputs("max")
        };
        let selection = pick(&hinted);
        assert_eq!(
            (selection.tier.as_str(), selection.source),
            ("medium", TierSource::Hint)
        );
        let learned = TierInputs {
            learned_tier: Some("micro"),
            ..hinted.clone()
        };
        assert_eq!(pick(&learned).tier, "micro");
        let explicit = TierInputs {
            event_tier: Some("max"),
            ..learned
        };
        let selection = pick(&explicit);
        assert_eq!(
            (selection.tier.as_str(), selection.source),
            ("max", TierSource::Event)
        );
    }

    #[test]
    fn the_plan_caps_every_source() {
        let table = table();
        let wanted = TierInputs {
            event_tier: Some("max"),
            ..inputs("small")
        };
        let selection = select_tier(&table, &wanted).unwrap();
        assert_eq!(selection.tier, "small");
        assert!(selection.capped);
        let free = TierInputs {
            heavy_hint: true,
            ..inputs("micro")
        };
        assert_eq!(select_tier(&table, &free).unwrap().tier, "micro");
    }

    #[test]
    fn targets_fall_back_to_the_next_larger_tier_then_the_default() {
        let table = table();
        let targets = TierTargets::parse(Some(r#"{"medium":"fn-medium","max":"fn-max"}"#));
        let small = select_tier(&table, &inputs("max")).unwrap();
        let resolved = targets.resolve(&table, &small, "fn-default");
        assert_eq!(resolved.target, "fn-medium");
        assert_eq!(resolved.tier.as_deref(), Some("medium"));
        let none = TierTargets::default().resolve(&table, &small, "fn-default");
        assert_eq!(none.target, "fn-default");
        assert_eq!(none.tier, None);
        assert!(TierTargets::parse(Some("not json")).is_empty());
    }

    #[test]
    fn memory_exhaustion_moves_the_learned_tier_up() {
        let table = table();
        let mut profile = Profile::default();
        let change = profile
            .record(
                &table,
                ok("small", 2040, 900),
                RunOutcome::MemoryExhausted,
                chrono::Utc::now(),
            )
            .unwrap();
        assert_eq!(
            (change.kind, change.to.as_str()),
            (ChangeKind::OomRetry, "medium")
        );
        assert_eq!(profile.learned(), Some("medium"));
    }

    #[test]
    fn a_run_that_vanished_near_its_limit_moves_up_without_a_retry_kind() {
        let table = table();
        let mut profile = Profile::default();
        let change = profile
            .record(
                &table,
                ok("small", 1900, 900),
                RunOutcome::Failed,
                chrono::Utc::now(),
            )
            .unwrap();
        assert_eq!(change.kind, ChangeKind::LearnedUp);
        let mut quiet = Profile::default();
        assert!(
            quiet
                .record(
                    &table,
                    ok("small", 300, 900),
                    RunOutcome::Failed,
                    chrono::Utc::now()
                )
                .is_none()
        );
    }

    #[test]
    fn ten_small_successes_step_down_one_tier() {
        let table = table();
        let mut profile = Profile::default();
        let now = chrono::Utc::now();
        for _ in 0..9 {
            assert!(
                profile
                    .record(&table, ok("small", 250, 1000), RunOutcome::Succeeded, now)
                    .is_none()
            );
        }
        let change = profile
            .record(&table, ok("small", 250, 1000), RunOutcome::Succeeded, now)
            .unwrap();
        assert_eq!(
            (change.kind, change.to.as_str(), change.runs),
            (ChangeKind::StepDown, "micro", Some(10))
        );
        assert_eq!(profile.learned(), Some("micro"));
    }

    #[test]
    fn a_peak_without_headroom_resets_the_streak() {
        let table = table();
        let mut profile = Profile::default();
        let now = chrono::Utc::now();
        for _ in 0..9 {
            profile.record(&table, ok("small", 250, 1000), RunOutcome::Succeeded, now);
        }
        profile.record(&table, ok("small", 900, 1000), RunOutcome::Succeeded, now);
        assert!(
            profile
                .record(&table, ok("small", 250, 1000), RunOutcome::Succeeded, now)
                .is_none()
        );
        assert_eq!(profile.learned(), None);
    }

    #[test]
    fn much_slower_runs_after_a_step_down_step_back_up_and_hold() {
        let table = table();
        let mut profile = Profile::default();
        let now = chrono::Utc::now();
        for _ in 0..10 {
            profile.record(&table, ok("small", 250, 1000), RunOutcome::Succeeded, now);
        }
        let change = profile
            .record(&table, ok("micro", 250, 5000), RunOutcome::Succeeded, now)
            .unwrap();
        assert_eq!(
            (change.kind, change.to.as_str()),
            (ChangeKind::StepUpSlow, "small")
        );
        for _ in 0..12 {
            assert!(
                profile
                    .record(&table, ok("small", 250, 1000), RunOutcome::Succeeded, now)
                    .is_none()
            );
        }
        assert_eq!(profile.learned(), Some("small"));
    }

    #[test]
    fn heavy_categories_are_recognised() {
        assert!(is_heavy_category("AI/ML/ONNX"));
        assert!(is_heavy_category("Document/PDF"));
        assert!(!is_heavy_category("Data/GitHub"));
    }

    #[test]
    fn tiered_names_suffix_only_a_known_tier() {
        assert_eq!(tiered_name("exec:jobs", Some("small")), "exec:jobs-small");
        assert_eq!(tiered_name("exec:jobs", None), "exec:jobs");
    }

    #[test]
    fn fixed_instance_never_claims_a_size_the_container_lacks() {
        let table = table();
        assert_eq!(fixed_instance(&table, None, None), (None, None));
        assert_eq!(
            fixed_instance(&table, None, Some(1024)),
            (Some("micro".into()), Some(1024))
        );
        assert_eq!(fixed_instance(&table, None, Some(3000)), (None, Some(3000)));
        assert_eq!(
            fixed_instance(&table, Some("medium"), None),
            (Some("medium".into()), Some(4096))
        );
        assert_eq!(
            fixed_instance(&table, Some("max"), Some(1024)),
            (Some("micro".into()), Some(1024))
        );
        assert_eq!(fixed_instance(&table, Some(" "), None), (None, None));
    }

    #[test]
    fn tier_targets_fall_back_to_the_default_target_without_one() {
        let table = table();
        let targets = TierTargets::new(HashMap::from([(
            "medium".to_string(),
            "http://medium:9000".to_string(),
        )]));
        let selection = |tier: &str| TierSelection {
            tier: tier.into(),
            memory_mb: 0,
            source: TierSource::Default,
            capped: false,
        };
        let small = targets.resolve(&table, &selection("small"), "http://base:9000");
        assert_eq!(small.target, "http://medium:9000");
        assert_eq!(small.tier.as_deref(), Some("medium"));
        let max = targets.resolve(&table, &selection("max"), "http://base:9000");
        assert_eq!(max.target, "http://base:9000");
        assert_eq!(max.tier, None);
    }

    #[test]
    fn each_backend_target_shape_resolves_to_its_own_tier() {
        let table = table();
        let selection = |tier: &str| TierSelection {
            tier: tier.into(),
            memory_mb: 0,
            source: TierSource::Event,
            capped: false,
        };
        let shapes = [
            r#"{"small":"http://flow-like-execution-manager-small:9000","max":"http://flow-like-execution-manager-max:9000"}"#,
            r#"{"small":"execution-small","medium":"execution-medium"}"#,
            r#"{"small":"projects/p/topics/flow-execution-small"}"#,
        ];
        for raw in shapes {
            let targets = TierTargets::parse(Some(raw));
            let small = targets.resolve(&table, &selection("small"), "default");
            assert_eq!(small.tier.as_deref(), Some("small"));
            assert_ne!(small.target, "default");
            let micro = targets.resolve(&table, &selection("micro"), "default");
            assert_eq!(micro.tier.as_deref(), Some("small"));
        }
        assert!(TierTargets::parse(Some("not json")).is_empty());
        assert!(TierTargets::parse(None).is_empty());
    }
}
