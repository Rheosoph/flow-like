use super::calendar::{MONDAY_ORIGIN_MS, SeriesStep, month_index, month_start};
use super::preparation::number;
use super::{
    ForecastAggregation, ForecastEmptyIntervals, ForecastIntervalUnit, ForecastResample,
    ForecastTableMapping,
};
use crate::inspection::auto_training_tables::TableBudget;
use flow_like_types::{Result, Value, anyhow, json::Map};

/// Interval boundaries of a resample: interval `n` starts at `start(n)`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Grid {
    Fixed { origin: i64, length: i64 },
    Months { span: i64 },
}

impl Grid {
    pub(crate) fn new(resample: &ForecastResample) -> Result<Self> {
        let every = i64::from(resample.every);
        if let Some(unit) = resample.unit.fixed_ms() {
            let length = every
                .checked_mul(unit)
                .ok_or_else(|| anyhow!("Resample interval is too long"))?;
            let default_origin = if resample.unit == ForecastIntervalUnit::Week {
                MONDAY_ORIGIN_MS
            } else {
                0
            };
            Ok(Self::Fixed {
                origin: resample.origin_ms.unwrap_or(default_origin),
                length,
            })
        } else {
            let months = resample.unit.months().expect("calendar unit");
            Ok(Self::Months {
                span: every * months,
            })
        }
    }

    pub(crate) fn index(&self, timestamp: i64) -> Result<i64> {
        match *self {
            Self::Fixed { origin, length } => timestamp
                .checked_sub(origin)
                .map(|offset| offset.div_euclid(length))
                .ok_or_else(|| anyhow!("Timestamp {timestamp} overflows the resample origin")),
            Self::Months { span } => Ok(month_index(timestamp)?.div_euclid(span)),
        }
    }

    pub(crate) fn start(&self, index: i64) -> Result<i64> {
        match *self {
            Self::Fixed { origin, length } => index
                .checked_mul(length)
                .and_then(|offset| offset.checked_add(origin))
                .ok_or_else(|| anyhow!("Resample intervals overflow epoch milliseconds")),
            Self::Months { span } => index
                .checked_mul(span)
                .ok_or_else(|| anyhow!("Resample intervals overflow epoch milliseconds"))
                .and_then(month_start),
        }
    }

    pub(crate) fn step(&self) -> SeriesStep {
        match *self {
            Self::Fixed { length, .. } => SeriesStep::Fixed(length),
            Self::Months { span } => SeriesStep::Months {
                every: u32::try_from(span).expect("span derives from a u32 times 12"),
                end_of_month: false,
            },
        }
    }
}

/// Number of intervals from `first` to `last` inclusive, if it fits in `maximum`.
pub(crate) fn interval_count(first: i64, last: i64, maximum: usize) -> Option<usize> {
    let count = i128::from(last) - i128::from(first) + 1;
    usize::try_from(count)
        .ok()
        .filter(|count| *count <= maximum)
}

fn aggregate(group: &[(i64, Value)], column: &str, resample: &ForecastResample) -> Result<Value> {
    if resample.aggregation == ForecastAggregation::Count {
        return Ok(Value::from(group.len() as u64));
    }
    let values = group
        .iter()
        .filter_map(|(_, row)| number(row, column, true).transpose())
        .collect::<Result<Vec<f64>>>()?;
    let combined = match resample.aggregation {
        _ if values.is_empty() => {
            return Ok(match (group.is_empty(), resample.empty_intervals) {
                (true, ForecastEmptyIntervals::Zero) => Value::from(0.0),
                _ => Value::Null,
            });
        }
        ForecastAggregation::Sum => values.iter().sum(),
        ForecastAggregation::Mean => values.iter().sum::<f64>() / values.len() as f64,
        ForecastAggregation::Min => values.iter().copied().fold(f64::INFINITY, f64::min),
        ForecastAggregation::Max => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ForecastAggregation::First => values[0],
        ForecastAggregation::Last => values[values.len() - 1],
        ForecastAggregation::Count => unreachable!("handled above"),
    };
    if !combined.is_finite() {
        return Err(anyhow!(
            "Combining column '{column}' per interval exceeds finite numbers"
        ));
    }
    Ok(Value::from(combined))
}

/// One synthetic row per interval from the first to the last occupied one, timestamped at the
/// interval start. `rows` must be sorted by timestamp.
pub(crate) fn resample_rows(
    id: &str,
    rows: &[(i64, Value)],
    mapping: &ForecastTableMapping,
    resample: &ForecastResample,
    budget: &TableBudget,
) -> Result<(Vec<(i64, Value)>, SeriesStep)> {
    let grid = Grid::new(resample)?;
    let mut occupied: Vec<(i64, usize, usize)> = Vec::new();
    for (position, (timestamp, _)) in rows.iter().enumerate() {
        let index = grid.index(*timestamp)?;
        match occupied.last_mut() {
            Some((last, _, end)) if *last == index => *end = position + 1,
            _ => occupied.push((index, position, position + 1)),
        }
    }
    let (first, last) = (
        occupied.first().expect("series has rows").0,
        occupied.last().expect("series has rows").0,
    );
    if first == last {
        return Err(anyhow!(
            "Series '{id}' fits in a single interval; use a shorter interval or more history"
        ));
    }
    let count = interval_count(first, last, budget.maximum_rows).ok_or_else(|| {
        anyhow!(
            "Series '{id}' would span more than {} intervals when combined per {} {:?}; choose a longer interval or filter the history",
            budget.maximum_rows,
            resample.every,
            resample.unit
        )
    })?;
    let mut intervals = Vec::with_capacity(count);
    let mut carried: Vec<Option<f64>> = vec![None; mapping.past_covariates.len()];
    let mut next = 0;
    for index in first..=last {
        let group = match occupied.get(next) {
            Some(&(at, start, end)) if at == index => {
                next += 1;
                &rows[start..end]
            }
            _ => &[],
        };
        let mut object = Map::new();
        for column in &mapping.targets {
            object.insert(column.clone(), aggregate(group, column, resample)?);
        }
        for (column, carry) in mapping.past_covariates.iter().zip(&mut carried) {
            if !group.is_empty() {
                let values = group
                    .iter()
                    .map(|(_, row)| number(row, column, false).map(|v| v.expect("non-null")))
                    .collect::<Result<Vec<f64>>>()?;
                *carry = Some(values.iter().sum::<f64>() / values.len() as f64);
            }
            object.insert(column.clone(), carry.map_or(Value::Null, Value::from));
        }
        intervals.push((grid.start(index)?, Value::Object(object)));
    }
    Ok((intervals, grid.step()))
}
