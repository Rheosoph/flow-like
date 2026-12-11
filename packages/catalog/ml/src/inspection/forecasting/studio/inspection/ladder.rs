use crate::inspection::forecasting::tables::{
    ForecastAggregation, ForecastEmptyIntervals, ForecastIntervalUnit, ForecastResample,
    resample::{Grid, interval_count},
};
use ForecastIntervalUnit::{Day, Hour, Millisecond, Minute, Month, Quarter, Second, Week, Year};

const EMPTY_SHARE_PREFERRED: f64 = 0.05;
const EMPTY_SHARE_TOLERATED: f64 = 0.3;
const SHORTEST_MONTH_MS: i64 = 28 * 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub every: u32,
    pub unit: ForecastIntervalUnit,
}

const LADDER: [Candidate; 23] = {
    const fn step(every: u32, unit: ForecastIntervalUnit) -> Candidate {
        Candidate { every, unit }
    }
    [
        step(1, Millisecond),
        step(10, Millisecond),
        step(100, Millisecond),
        step(1, Second),
        step(5, Second),
        step(10, Second),
        step(15, Second),
        step(30, Second),
        step(1, Minute),
        step(5, Minute),
        step(10, Minute),
        step(15, Minute),
        step(30, Minute),
        step(1, Hour),
        step(2, Hour),
        step(3, Hour),
        step(6, Hour),
        step(12, Hour),
        step(1, Day),
        step(1, Week),
        step(1, Month),
        step(1, Quarter),
        step(1, Year),
    ]
};

impl Candidate {
    fn shortest_ms(self) -> i64 {
        let every = i64::from(self.every);
        match self.unit.fixed_ms() {
            Some(length) => every * length,
            None => every * self.unit.months().unwrap_or(1) * SHORTEST_MONTH_MS,
        }
    }

    fn resample(self) -> ForecastResample {
        ForecastResample {
            every: self.every,
            unit: self.unit,
            aggregation: ForecastAggregation::Sum,
            empty_intervals: ForecastEmptyIntervals::Missing,
            origin_ms: None,
        }
    }
}

pub(super) fn series_bounds<'a>(series: impl Iterator<Item = &'a [i64]>) -> Option<(i64, i64)> {
    series
        .filter(|times| !times.is_empty())
        .map(|times| (times[0], times[times.len() - 1]))
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

struct Coverage {
    every_series_has_two: bool,
    empty_share: f64,
}

fn coverage(series: &[&[i64]], candidate: Candidate, maximum_rows: usize) -> Option<Coverage> {
    let grid = Grid::new(&candidate.resample()).ok()?;
    let (mut total, mut occupied) = (0usize, 0usize);
    let mut every_series_has_two = true;
    for times in series {
        let mut indexes = times
            .iter()
            .map(|time| grid.index(*time))
            .collect::<flow_like_types::Result<Vec<_>>>()
            .ok()?;
        indexes.dedup();
        let count = interval_count(indexes[0], indexes[indexes.len() - 1], maximum_rows)?;
        total = total
            .checked_add(count)
            .filter(|total| *total <= maximum_rows)?;
        occupied += indexes.len();
        every_series_has_two &= count >= 2;
    }
    Some(Coverage {
        every_series_has_two,
        empty_share: (total - occupied) as f64 / total as f64,
    })
}

/// The first nice interval, at least as long as the smallest gap between distinct timestamps (or
/// longer than `floor`), that leaves every series two intervals and few empty ones.
pub(super) fn suggest<'a>(
    series: impl Iterator<Item = &'a [i64]>,
    maximum_rows: usize,
    floor: Option<Candidate>,
) -> Option<Candidate> {
    let series = series.filter(|times| !times.is_empty()).collect::<Vec<_>>();
    let smallest_gap = series
        .iter()
        .flat_map(|times| times.windows(2).map(|pair| pair[1] - pair[0]))
        .filter(|gap| *gap > 0)
        .min();
    let minimum = match (floor, smallest_gap) {
        (Some(floor), _) => floor.shortest_ms().saturating_add(1),
        (None, Some(gap)) => gap,
        (None, None) => return None,
    };
    let mut tolerated = None;
    let mut coarsest = None;
    for candidate in LADDER.iter().filter(|c| c.shortest_ms() >= minimum) {
        let Some(found) = coverage(&series, *candidate, maximum_rows) else {
            continue;
        };
        if !found.every_series_has_two {
            continue;
        }
        if found.empty_share <= EMPTY_SHARE_PREFERRED {
            return Some(*candidate);
        }
        if found.empty_share <= EMPTY_SHARE_TOLERATED && tolerated.is_none() {
            tolerated = Some(*candidate);
        }
        coarsest = Some(*candidate);
    }
    tolerated.or(coarsest)
}
