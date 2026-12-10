use super::StudioForecastStep;
use super::ladder::Candidate;
use crate::inspection::forecasting::tables::{
    ForecastIntervalUnit,
    calendar::{MONDAY_ORIGIN_MS, SeriesStep},
};

const DESCENDING: [ForecastIntervalUnit; 6] = [
    ForecastIntervalUnit::Week,
    ForecastIntervalUnit::Day,
    ForecastIntervalUnit::Hour,
    ForecastIntervalUnit::Minute,
    ForecastIntervalUnit::Second,
    ForecastIntervalUnit::Millisecond,
];

pub(super) fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (position, digit) in digits.chars().enumerate() {
        if position > 0 && (digits.len() - position).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn singular(unit: ForecastIntervalUnit) -> &'static str {
    match unit {
        ForecastIntervalUnit::Millisecond => "ms",
        ForecastIntervalUnit::Second => "second",
        ForecastIntervalUnit::Minute => "minute",
        ForecastIntervalUnit::Hour => "hour",
        ForecastIntervalUnit::Day => "day",
        ForecastIntervalUnit::Week => "week",
        ForecastIntervalUnit::Month => "month",
        ForecastIntervalUnit::Quarter => "quarter",
        ForecastIntervalUnit::Year => "year",
    }
}

/// "1 second", "15 minutes", "100 ms".
pub(super) fn unit_label(every: u32, unit: ForecastIntervalUnit) -> String {
    let name = singular(unit);
    if unit == ForecastIntervalUnit::Millisecond || every == 1 {
        format!("{every} {name}")
    } else {
        format!("{every} {name}s")
    }
}

pub(super) fn unit_plural(unit: ForecastIntervalUnit) -> &'static str {
    match unit {
        ForecastIntervalUnit::Millisecond => "milliseconds",
        ForecastIntervalUnit::Second => "seconds",
        ForecastIntervalUnit::Minute => "minutes",
        ForecastIntervalUnit::Hour => "hours",
        ForecastIntervalUnit::Day => "days",
        ForecastIntervalUnit::Week => "weeks",
        ForecastIntervalUnit::Month => "months",
        ForecastIntervalUnit::Quarter => "quarters",
        ForecastIntervalUnit::Year => "years",
    }
}

/// The largest fixed unit that divides `milliseconds` evenly.
pub(super) fn fixed_candidate(milliseconds: i64) -> Candidate {
    DESCENDING
        .iter()
        .find_map(|unit| {
            let length = unit.fixed_ms().expect("fixed unit");
            let every = u32::try_from(milliseconds / length).ok()?;
            (milliseconds % length == 0 && every >= 1).then_some(Candidate { every, unit: *unit })
        })
        .unwrap_or(Candidate {
            every: u32::try_from(milliseconds.max(1)).unwrap_or(u32::MAX),
            unit: ForecastIntervalUnit::Millisecond,
        })
}

pub(super) fn duration_label(milliseconds: i64) -> String {
    let candidate = fixed_candidate(milliseconds);
    unit_label(candidate.every, candidate.unit)
}

/// `origin_ms` that puts interval boundaries on `timestamp`, or none when UTC alignment already does.
pub(super) fn grid_origin(timestamp: i64, candidate: Candidate) -> Option<i64> {
    let length = i64::from(candidate.every) * candidate.unit.fixed_ms()?;
    let default = if candidate.unit == ForecastIntervalUnit::Week {
        MONDAY_ORIGIN_MS
    } else {
        0
    };
    ((timestamp - default).rem_euclid(length) != 0).then(|| timestamp.rem_euclid(length))
}

pub(super) fn step_label(step: SeriesStep) -> StudioForecastStep {
    let (every, unit) = match step {
        SeriesStep::Fixed(milliseconds) => {
            let candidate = fixed_candidate(milliseconds);
            (candidate.every, candidate.unit)
        }
        SeriesStep::Months { every, .. } if every % 12 == 0 => {
            (every / 12, ForecastIntervalUnit::Year)
        }
        SeriesStep::Months { every, .. } if every % 3 == 0 => {
            (every / 3, ForecastIntervalUnit::Quarter)
        }
        SeriesStep::Months { every, .. } => (every, ForecastIntervalUnit::Month),
    };
    StudioForecastStep {
        every,
        unit,
        label: unit_label(every, unit),
    }
}
