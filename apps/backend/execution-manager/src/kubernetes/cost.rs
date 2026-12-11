//! What a run costs a slot, learned from the runs before it.
//!
//! A board's estimate starts from what is known one level up: the app's runs,
//! then all runs. Each run of the board pulls the estimate towards what that
//! board really used, and a margin that shrinks with every run keeps
//! unfamiliar boards from being packed too tightly. With nothing learned yet,
//! a run costs the slot's even share, which packs as many runs as configured.
use std::collections::HashMap;

/// Prior runs a board's own history is weighed against.
const PRIOR_WEIGHT: f64 = 2.0;
/// Runs before the app's history replaces the global one as the prior.
const APP_RUNS: u32 = 3;
/// Runs before the global history replaces the slot's even share as the prior.
const GLOBAL_RUNS: u32 = 10;
/// Newer runs weigh at least this much, so a changed board is relearned.
const RECENT_WEIGHT: f64 = 0.2;
/// A first run of an unknown board is assumed to cost this much more.
const UNKNOWN_MARGIN: f64 = 0.5;
const BOARDS: usize = 4096;
const MIN_CPU: f64 = 0.02;
const MIN_MEMORY: f64 = 16.0 * 1024.0 * 1024.0;
/// Shorter runs say little about their rate: startup dominates their CPU time.
const MIN_WALL_SECONDS: f64 = 0.5;
/// Absorbs rounding, so an even share times the seats still fits the budget.
const TOLERANCE: f64 = 1e-9;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cost {
    /// Cores the run keeps busy on average.
    pub cpu: f64,
    /// Peak private memory in bytes.
    pub memory: f64,
}

impl Cost {
    pub fn add(self, other: Self) -> Self {
        Self {
            cpu: self.cpu + other.cpu,
            memory: self.memory + other.memory,
        }
    }

    pub fn max(self, other: Self) -> Self {
        Self {
            cpu: self.cpu.max(other.cpu),
            memory: self.memory.max(other.memory),
        }
    }

    pub fn fits(self, other: Self, budget: Self) -> bool {
        self.cpu + other.cpu <= budget.cpu * (1.0 + TOLERANCE)
            && self.memory + other.memory <= budget.memory * (1.0 + TOLERANCE)
    }
}

/// What a finished run used.
pub struct Usage {
    pub cpu_seconds: f64,
    pub wall_seconds: f64,
    pub peak_bytes: u64,
}

#[derive(Clone, Copy, Default)]
struct Stats {
    runs: u32,
    mean: Cost,
    seen: u64,
}

impl Stats {
    fn add(&mut self, cost: Cost, tick: u64) {
        let weight = (1.0 / f64::from(self.runs + 1)).max(RECENT_WEIGHT);
        self.mean.cpu += (cost.cpu - self.mean.cpu) * weight;
        self.mean.memory += (cost.memory - self.mean.memory) * weight;
        self.runs = self.runs.saturating_add(1);
        self.seen = tick;
    }
}

pub struct CostModel {
    even_share: Cost,
    limit: Cost,
    boards: HashMap<String, Stats>,
    apps: HashMap<String, Stats>,
    global: Stats,
    tick: u64,
}

fn board_key(app: &str, board: &str, node: &str) -> String {
    format!("{app}\0{board}\0{node}")
}

impl CostModel {
    /// `even_share` is what a run may use when every seat of a slot is taken;
    /// `limit` is what one run may use at most.
    pub fn new(even_share: Cost, limit: Cost) -> Self {
        Self {
            even_share,
            limit,
            boards: HashMap::new(),
            apps: HashMap::new(),
            global: Stats::default(),
            tick: 0,
        }
    }

    /// The learned prior for a board of this app, if anything was learned.
    fn prior(&self, app: &str) -> Option<Cost> {
        match self.apps.get(app) {
            Some(stats) if stats.runs >= APP_RUNS => Some(stats.mean),
            _ if self.global.runs >= GLOBAL_RUNS => Some(self.global.mean),
            _ => None,
        }
    }

    /// What a run of this app costs when nothing is known about its board.
    pub fn app_estimate(&self, app: &str) -> Cost {
        self.prior(app)
            .map_or(self.even_share, |prior| self.bounded(prior, 0))
    }

    pub fn estimate(&self, app: &str, board: &str, node: &str) -> Cost {
        let Some(stats) = self.boards.get(&board_key(app, board, node)) else {
            return self.app_estimate(app);
        };
        let prior = self.prior(app).unwrap_or(self.even_share);
        let runs = f64::from(stats.runs);
        let blend =
            |own: f64, prior: f64| (runs * own + PRIOR_WEIGHT * prior) / (runs + PRIOR_WEIGHT);
        self.bounded(
            Cost {
                cpu: blend(stats.mean.cpu, prior.cpu),
                memory: blend(stats.mean.memory, prior.memory),
            },
            stats.runs,
        )
    }

    fn bounded(&self, cost: Cost, runs: u32) -> Cost {
        let margin = 1.0 + UNKNOWN_MARGIN / f64::from(runs + 1);
        Cost {
            cpu: (cost.cpu * margin).clamp(MIN_CPU, self.limit.cpu),
            memory: (cost.memory * margin).clamp(MIN_MEMORY, self.limit.memory),
        }
    }

    pub fn record(&mut self, app: &str, board: &str, node: &str, usage: &Usage) {
        let cost = Cost {
            cpu: usage.cpu_seconds / usage.wall_seconds.max(MIN_WALL_SECONDS),
            memory: usage.peak_bytes as f64,
        };
        if !cost.cpu.is_finite() || cost.cpu < 0.0 {
            return;
        }
        self.tick += 1;
        let tick = self.tick;
        if self.boards.len() >= BOARDS
            && !self.boards.contains_key(&board_key(app, board, node))
            && let Some(oldest) = self
                .boards
                .iter()
                .min_by_key(|(_, stats)| stats.seen)
                .map(|(key, _)| key.clone())
        {
            self.boards.remove(&oldest);
        }
        self.boards
            .entry(board_key(app, board, node))
            .or_default()
            .add(cost, tick);
        if self.apps.len() >= BOARDS
            && !self.apps.contains_key(app)
            && let Some(oldest) = self
                .apps
                .iter()
                .min_by_key(|(_, stats)| stats.seen)
                .map(|(key, _)| key.clone())
        {
            self.apps.remove(&oldest);
        }
        self.apps.entry(app.to_owned()).or_default().add(cost, tick);
        self.global.add(cost, tick);
    }

    pub fn boards(&self) -> usize {
        self.boards.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: f64 = 1024.0 * 1024.0;

    fn model() -> CostModel {
        CostModel::new(
            Cost {
                cpu: 0.25,
                memory: 160.0 * MIB,
            },
            Cost {
                cpu: 2.0,
                memory: 1024.0 * MIB,
            },
        )
    }

    fn usage(cpu: f64, wall: f64, peak_mib: f64) -> Usage {
        Usage {
            cpu_seconds: cpu,
            wall_seconds: wall,
            peak_bytes: (peak_mib * MIB) as u64,
        }
    }

    #[test]
    fn without_any_history_a_run_costs_the_even_share_so_packing_stays_as_configured() {
        let model = model();
        let cost = model.estimate("app", "board", "event");
        assert_eq!(cost, model.even_share);
        let budget = Cost {
            cpu: 1.0,
            memory: 640.0 * MIB,
        };
        let mut load = Cost::default();
        for _ in 0..4 {
            assert!(load.fits(cost, budget));
            load = load.add(cost);
        }
        assert!(!load.fits(cost, budget));
    }

    #[test]
    fn a_board_converges_on_what_it_uses_and_its_margin_shrinks() {
        let mut model = model();
        for _ in 0..20 {
            model.record("app", "llm", "event", &usage(0.3, 30.0, 90.0));
        }
        let cost = model.estimate("app", "llm", "event");
        assert!(cost.cpu < 0.05, "{cost:?}");
        assert!(cost.memory < 110.0 * MIB, "{cost:?}");
        for _ in 0..20 {
            model.record("app", "heavy", "event", &usage(9.0, 6.0, 600.0));
        }
        let heavy = model.estimate("app", "heavy", "event");
        assert!(heavy.cpu > 1.3 && heavy.cpu <= 2.0, "{heavy:?}");
    }

    #[test]
    fn an_unknown_board_starts_from_its_apps_history_then_from_all_runs() {
        let mut model = model();
        for _ in 0..3 {
            model.record("waiting", "a", "event", &usage(0.2, 20.0, 64.0));
        }
        let sibling = model.estimate("waiting", "b", "event");
        assert!(sibling.cpu < 0.05, "{sibling:?}");
        assert!(
            (sibling.memory - 96.0 * MIB).abs() < 1.0,
            "an unfamiliar board pays the margin: {sibling:?}"
        );
        let stranger = model.estimate("other", "c", "event");
        assert_eq!(
            stranger, model.even_share,
            "3 runs are not yet a global history"
        );
        for _ in 0..7 {
            model.record("waiting", "a", "event", &usage(0.2, 20.0, 64.0));
        }
        assert!(model.estimate("other", "c", "event").cpu < 0.05);
    }

    #[test]
    fn a_changed_board_is_relearned_within_a_few_runs() {
        let mut model = model();
        for _ in 0..100 {
            model.record("app", "board", "event", &usage(0.1, 10.0, 64.0));
        }
        for _ in 0..8 {
            model.record("app", "board", "event", &usage(10.0, 5.0, 64.0));
        }
        assert!(model.estimate("app", "board", "event").cpu > 1.3);
    }

    #[test]
    fn estimates_stay_within_one_run_and_short_runs_do_not_inflate_rates() {
        let mut model = model();
        model.record("app", "burst", "event", &usage(0.4, 0.01, 4096.0));
        let cost = model.estimate("app", "burst", "event");
        assert!(cost.cpu <= 0.8 * 1.25 + 1e-9, "{cost:?}");
        assert!(cost.memory <= 1024.0 * MIB);
        model.record("app", "nan", "event", &usage(f64::NAN, 1.0, 1.0));
        assert_eq!(model.boards(), 1);
    }

    #[test]
    fn the_board_table_stays_bounded() {
        let mut model = model();
        for index in 0..BOARDS + 10 {
            model.record("app", &index.to_string(), "event", &usage(1.0, 2.0, 64.0));
        }
        assert_eq!(model.boards(), BOARDS);
    }
}
