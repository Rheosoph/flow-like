use super::ForecastIntervalUnit;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use flow_like_types::{Result, anyhow};

const DAY_MS: i64 = 86_400_000;
pub(crate) const WEEK_MS: i64 = 7 * DAY_MS;
/// 1970-01-05, the first Monday after the epoch.
pub(crate) const MONDAY_ORIGIN_MS: i64 = 4 * DAY_MS;

/// Spacing between consecutive points of a series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeriesStep {
    Fixed(i64),
    /// Calendar months: the time of day is kept and the day is the anchor's day clamped to the
    /// month length, or the last day of the month when `end_of_month`.
    Months {
        every: u32,
        end_of_month: bool,
    },
}

impl SeriesStep {
    /// The timestamp `steps` steps after `anchor`; negative steps go back.
    pub(crate) fn shift(self, anchor: i64, steps: i64) -> Result<i64> {
        let overflow = || anyhow!("Forecast timestamps overflow epoch milliseconds");
        match self {
            Self::Fixed(frequency) => frequency
                .checked_mul(steps)
                .and_then(|offset| anchor.checked_add(offset))
                .ok_or_else(overflow),
            Self::Months {
                every,
                end_of_month,
            } => {
                let time = datetime(anchor)?;
                let index = i64::from(every)
                    .checked_mul(steps)
                    .and_then(|months| months.checked_add(month_of(time)))
                    .ok_or_else(overflow)?;
                let (year, month) = year_and_month(index)?;
                let last_day = days_in_month(year, month)?;
                let day = if end_of_month {
                    last_day
                } else {
                    time.day().min(last_day)
                };
                NaiveDate::from_ymd_opt(year, month, day)
                    .map(|date| date.and_time(time.time()).and_utc().timestamp_millis())
                    .ok_or_else(overflow)
            }
        }
    }
}

impl ForecastIntervalUnit {
    pub(crate) fn fixed_ms(self) -> Option<i64> {
        match self {
            Self::Millisecond => Some(1),
            Self::Second => Some(1_000),
            Self::Minute => Some(60_000),
            Self::Hour => Some(3_600_000),
            Self::Day => Some(DAY_MS),
            Self::Week => Some(WEEK_MS),
            Self::Month | Self::Quarter | Self::Year => None,
        }
    }

    pub(crate) fn months(self) -> Option<i64> {
        match self {
            Self::Month => Some(1),
            Self::Quarter => Some(3),
            Self::Year => Some(12),
            _ => None,
        }
    }
}

fn datetime(milliseconds: i64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp_millis(milliseconds)
        .ok_or_else(|| anyhow!("Timestamp {milliseconds} is outside the supported calendar range"))
}

fn month_of(time: DateTime<Utc>) -> i64 {
    i64::from(time.year() - 1970) * 12 + i64::from(time.month0())
}

fn year_and_month(index: i64) -> Result<(i32, u32)> {
    let year = i32::try_from(1970 + index.div_euclid(12))
        .map_err(|_| anyhow!("Forecast timestamps overflow epoch milliseconds"))?;
    Ok((year, index.rem_euclid(12) as u32 + 1))
}

fn days_in_month(year: i32, month: u32) -> Result<u32> {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .and_then(|date| date.pred_opt())
        .map(|date| date.day())
        .ok_or_else(|| anyhow!("Forecast timestamps overflow epoch milliseconds"))
}

/// Months since 1970-01 of the month containing `milliseconds`.
pub(crate) fn month_index(milliseconds: i64) -> Result<i64> {
    datetime(milliseconds).map(month_of)
}

/// First instant of the month with the given index since 1970-01.
pub(crate) fn month_start(index: i64) -> Result<i64> {
    let (year, month) = year_and_month(index)?;
    NaiveDate::from_ymd_opt(year, month, 1)
        .map(|date| {
            date.and_time(chrono::NaiveTime::MIN)
                .and_utc()
                .timestamp_millis()
        })
        .ok_or_else(|| anyhow!("Timestamp is outside the supported calendar range"))
}

/// Monthly, quarterly or yearly spacing: every timestamp has the same time of day and either the
/// same day of month up to 28 or the last day of its month, and all steps span the same months.
pub(crate) fn infer_months(times: &[i64]) -> Option<SeriesStep> {
    if times.len() < 3 {
        return None;
    }
    let points = times
        .iter()
        .map(|time| datetime(*time).ok())
        .collect::<Option<Vec<_>>>()?;
    let first = points[0];
    let months = points[1..]
        .iter()
        .zip(&points)
        .map(|(next, previous)| month_of(*next) - month_of(*previous))
        .collect::<Vec<_>>();
    let every = u32::try_from(months[0]).ok().filter(|every| *every >= 1)?;
    if months.iter().any(|gap| *gap != i64::from(every))
        || points.iter().any(|point| point.time() != first.time())
    {
        return None;
    }
    let end_of_month = |point: &DateTime<Utc>| {
        days_in_month(point.year(), point.month()).is_ok_and(|last| last == point.day())
    };
    if first.day() <= 28 && points.iter().all(|point| point.day() == first.day()) {
        Some(SeriesStep::Months {
            every,
            end_of_month: false,
        })
    } else if points.iter().all(end_of_month) {
        Some(SeriesStep::Months {
            every,
            end_of_month: true,
        })
    } else {
        None
    }
}
