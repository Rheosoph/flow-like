use super::{
    StudioForecastInputError, empty_params,
    preparation::{MAXIMUM_BYTES, MAXIMUM_ROWS, validate_serialized_size},
};
use crate::inspection::auto_training_tables::{TableBudget, TemporalUnit};
use crate::inspection::forecasting::tables::{
    ForecastAggregation, ForecastEmptyIntervals, ForecastIntervalUnit, ForecastResample,
    ForecastTableMapping,
    calendar::{SeriesStep, infer_months},
    preparation::{group_rows, prepare},
    resample::{Grid, interval_count},
};
use flow_like_types::{Result, Value, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod ladder;
mod text;

use ladder::{Candidate, series_bounds, suggest};
use text::{grouped, step_label, unit_label, unit_plural};

const DEFAULT_HORIZON: usize = 24;
const SPARSE_SHARE: f64 = 0.3;

fn default_horizon() -> usize {
    DEFAULT_HORIZON
}

/// Dry-run of a forecast's data preparation: reads the same rows as a forecast but needs no model.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct StudioForecastInspectRequest {
    pub sql: String,
    #[serde(default = "empty_params")]
    pub params: Value,
    pub mapping: ForecastTableMapping,
    #[serde(default = "default_horizon")]
    pub horizon: usize,
    #[serde(default)]
    pub future_sql: Option<String>,
    #[serde(default = "empty_params")]
    pub future_params: Value,
    #[serde(default)]
    pub budget: TableBudget,
}

/// The request's row, byte and tensor limits; a malformed request is an input error.
pub fn inspect_budget(request: &StudioForecastInspectRequest) -> Result<TableBudget> {
    let checked = || -> Result<TableBudget> {
        request.budget.validate()?;
        for sql in std::iter::once(&request.sql).chain(request.future_sql.iter()) {
            if sql.trim().is_empty() || sql.len() > 256 * 1024 {
                bail!("Forecast SQL must be nonempty and at most 256 KiB");
            }
        }
        for params in [&request.params, &request.future_params] {
            validate_serialized_size(params, 1024 * 1024)?;
        }
        Ok(TableBudget {
            maximum_rows: request.budget.maximum_rows.min(MAXIMUM_ROWS),
            maximum_bytes: request.budget.maximum_bytes.min(MAXIMUM_BYTES),
            maximum_tensor_elements: request
                .budget
                .maximum_tensor_elements
                .min(flow_like_ml_forecast::MAX_FORECAST_ELEMENTS),
        })
    };
    checked().map_err(|error| StudioForecastInputError(error.to_string()).into())
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct StudioForecastInspection {
    /// Source rows read.
    pub rows: usize,
    pub series: usize,
    /// Fewest and most points per series the model would see after combining rows.
    pub points_min: usize,
    pub points_max: usize,
    /// The step the model would use, when one is known.
    pub step: Option<StudioForecastStep>,
    pub first_ms: Option<i64>,
    pub last_ms: Option<i64>,
    pub findings: Vec<StudioForecastFinding>,
    /// Preparing the forecast succeeds with this mapping and horizon.
    pub ready: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StudioForecastStep {
    pub every: u32,
    pub unit: ForecastIntervalUnit,
    /// For example "1 second", "15 minutes" or "1 month".
    pub label: String,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum StudioFindingSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StudioForecastFindingCode {
    DuplicateTimestamps,
    IrregularSpacing,
    MissingIntervals,
    SinglePointSeries,
    SparseIntervals,
    CalendarSpacing,
    ShortHistory,
    PrepareFailed,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct StudioForecastFinding {
    pub code: StudioForecastFindingCode,
    pub severity: StudioFindingSeverity,
    pub message: String,
    /// The first fix is the recommended one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixes: Vec<StudioForecastFix>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct StudioForecastFix {
    pub label: String,
    pub mapping: StudioForecastMappingPatch,
}

/// Fields present replace the mapping's value, null clears it, absent fields stay as they are.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StudioForecastMappingPatch {
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<ForecastResample>")]
    pub resample: Option<Option<ForecastResample>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub series_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<i64>")]
    pub frequency_ms: Option<Option<i64>>,
}

mod nullable {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer, T: Serialize>(
        value: &Option<Option<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

impl StudioForecastMappingPatch {
    pub fn apply(&self, mapping: &mut ForecastTableMapping) {
        if let Some(resample) = &self.resample {
            mapping.resample = resample.clone();
        }
        if let Some(series_id) = &self.series_id {
            mapping.series_id = series_id.clone();
        }
        if let Some(frequency_ms) = self.frequency_ms {
            mapping.frequency_ms = frequency_ms;
        }
    }
}

type Source = (Vec<Value>, BTreeMap<String, TemporalUnit>);

/// Describes why the rows are or are not a forecastable series and how to fix the mapping.
/// Data problems are findings; only a malformed budget is an error.
pub fn inspect_forecast(
    request: &StudioForecastInspectRequest,
    budget: TableBudget,
    history: Source,
    future: Option<Source>,
) -> Result<StudioForecastInspection> {
    budget.validate()?;
    let mapping = &request.mapping;
    let (rows, units) = history;
    let grouped_rows = match mapping
        .validate()
        .and_then(|_| group_rows(rows.clone(), mapping, &units, true))
    {
        Ok((groups, _)) => groups,
        Err(error) => return Ok(StudioForecastInspection::failed(rows.len(), &error)),
    };
    let mut inspection = StudioForecastInspection::empty(rows.len());
    let integers = integer_targets(&grouped_rows, mapping);
    let series = grouped_rows
        .into_iter()
        .map(|(id, rows)| (id, rows.into_iter().map(|(time, _)| time).collect()))
        .collect::<Vec<(String, Vec<i64>)>>();
    let prepared = prepare(
        rows,
        &units,
        future.as_ref().map(|(rows, units)| (rows.clone(), units)),
        mapping,
        request.horizon,
        Vec::new(),
        &budget,
    );
    inspection.series = series.len();
    inspection.ready = prepared.is_ok();
    let analysis = Analysis {
        mapping,
        series: &series,
        integers,
        budget: &budget,
    };
    let analyzed = analysis.run(&mut inspection);
    if !mapping.known_covariates.is_empty() {
        without_resample_fixes(&mut inspection.findings);
    }
    let covered = inspection
        .findings
        .iter()
        .any(|finding| finding.severity == StudioFindingSeverity::Error);
    if let Err(error) = &prepared
        && !covered
    {
        inspection.findings.push(prepare_failed(error));
    }
    if analyzed.is_err() {
        inspection.points_min = 0;
        inspection.points_max = 0;
    }
    if inspection.step.is_none()
        && let Ok(prepared) = &prepared
    {
        inspection.step = prepared.clocks.first().map(|(_, step)| step_label(*step));
    }
    if inspection.points_min > 0 && inspection.points_min < 2 * request.horizon {
        inspection.findings.push(StudioForecastFinding {
            code: StudioForecastFindingCode::ShortHistory,
            severity: StudioFindingSeverity::Warning,
            message: format!(
                "The shortest series has {} points but the horizon is {}; at least {} points of history work best.",
                grouped(inspection.points_min),
                request.horizon,
                grouped(2 * request.horizon)
            ),
            fixes: Vec::new(),
        });
    }
    inspection.findings.sort_by_key(|finding| finding.severity);
    Ok(inspection)
}

/// Known future covariates cannot be resampled, so fixes that combine rows would only fail.
fn without_resample_fixes(findings: &mut [StudioForecastFinding]) {
    for finding in findings {
        let before = finding.fixes.len();
        finding
            .fixes
            .retain(|fix| !matches!(fix.mapping.resample, Some(Some(_))));
        if finding.fixes.len() < before {
            finding.message.push_str(
                " Rows can't be combined automatically while known future covariates are mapped: \
                 aggregate history and future rows per interval in their SQL, or remove the known covariates.",
            );
        }
    }
}

fn prepare_failed(error: impl std::fmt::Display) -> StudioForecastFinding {
    StudioForecastFinding {
        code: StudioForecastFindingCode::PrepareFailed,
        severity: StudioFindingSeverity::Error,
        message: error.to_string(),
        fixes: Vec::new(),
    }
}

impl StudioForecastInspection {
    fn empty(rows: usize) -> Self {
        Self {
            rows,
            series: 0,
            points_min: 0,
            points_max: 0,
            step: None,
            first_ms: None,
            last_ms: None,
            findings: Vec::new(),
            ready: false,
        }
    }

    /// `rows` source rows that cannot be prepared at all, for the reason `error` gives.
    pub fn failed(rows: usize, error: impl std::fmt::Display) -> Self {
        let mut inspection = Self::empty(rows);
        inspection.findings.push(prepare_failed(error));
        inspection
    }
}

fn integer_targets(
    groups: &BTreeMap<String, Vec<(i64, Value)>>,
    mapping: &ForecastTableMapping,
) -> bool {
    let mut any = false;
    for (_, row) in groups.values().flatten() {
        for column in &mapping.targets {
            match row.get(column) {
                Some(Value::Number(number)) if number.is_i64() || number.is_u64() => any = true,
                Some(Value::Null) | None => {}
                _ => return false,
            }
        }
    }
    any
}

enum Shape {
    Single,
    Duplicates { distinct: usize },
    Regular,
    Calendar(SeriesStep),
    Gapped { step: i64, missing: usize },
    Irregular { smallest: i64, largest: i64 },
}

fn shape(times: &[i64], frequency_ms: Option<i64>) -> Shape {
    let mut distinct = times.to_vec();
    distinct.dedup();
    if times.len() < 2 {
        return Shape::Single;
    }
    if distinct.len() != times.len() {
        return Shape::Duplicates {
            distinct: distinct.len(),
        };
    }
    let gaps = distinct
        .windows(2)
        .map(|pair| pair[1].saturating_sub(pair[0]))
        .collect::<Vec<_>>();
    let mut counts = BTreeMap::new();
    for gap in &gaps {
        *counts.entry(*gap).or_insert(0usize) += 1;
    }
    let (&common, &common_count) = counts
        .iter()
        .max_by_key(|(gap, count)| (**count, std::cmp::Reverse(**gap)))
        .expect("at least one gap");
    if frequency_ms.is_none_or(|frequency| frequency == common) && counts.len() == 1 {
        return Shape::Regular;
    }
    if frequency_ms.is_none()
        && let Some(step) = infer_months(times)
    {
        return Shape::Calendar(step);
    }
    let step = frequency_ms.unwrap_or(common);
    let dominant = frequency_ms.is_some() || common_count * 2 >= gaps.len();
    if step > 0 && dominant && gaps.iter().all(|gap| gap % step == 0) {
        return Shape::Gapped {
            step,
            missing: gaps.iter().map(|gap| (gap / step - 1) as usize).sum(),
        };
    }
    Shape::Irregular {
        smallest: *counts.keys().next().expect("at least one gap"),
        largest: *counts.keys().next_back().expect("at least one gap"),
    }
}

struct Analysis<'a> {
    mapping: &'a ForecastTableMapping,
    series: &'a [(String, Vec<i64>)],
    integers: bool,
    budget: &'a TableBudget,
}

impl Analysis<'_> {
    fn run(&self, inspection: &mut StudioForecastInspection) -> Result<()> {
        match &self.mapping.resample {
            Some(resample) => self.resampled(resample, inspection),
            None => {
                self.raw(inspection);
                Ok(())
            }
        }
    }

    fn combine(&self, candidate: Candidate) -> StudioForecastFix {
        self.combine_with(
            candidate,
            if self.integers {
                ForecastAggregation::Sum
            } else {
                ForecastAggregation::Mean
            },
            None,
            None,
        )
    }

    fn combine_with(
        &self,
        candidate: Candidate,
        aggregation: ForecastAggregation,
        empty: Option<ForecastEmptyIntervals>,
        origin_ms: Option<i64>,
    ) -> StudioForecastFix {
        let empty_intervals = empty.unwrap_or(match aggregation {
            ForecastAggregation::Sum | ForecastAggregation::Count => ForecastEmptyIntervals::Zero,
            _ => ForecastEmptyIntervals::Missing,
        });
        let resample = ForecastResample {
            every: candidate.every,
            unit: candidate.unit,
            aggregation,
            empty_intervals,
            origin_ms,
        };
        let aggregation_name = format!("{aggregation:?}").to_lowercase();
        let empty_text = match empty_intervals {
            ForecastEmptyIntervals::Zero => "count as 0",
            ForecastEmptyIntervals::Missing => "stay missing",
        };
        StudioForecastFix {
            label: format!(
                "Combine rows per {} ({aggregation_name}); empty {} {empty_text}",
                unit_label(candidate.every, candidate.unit),
                unit_plural(candidate.unit)
            ),
            mapping: StudioForecastMappingPatch {
                resample: Some(Some(resample)),
                frequency_ms: self.mapping.frequency_ms.map(|_| None),
                ..Default::default()
            },
        }
    }

    fn suggested(&self, floor: Option<Candidate>) -> Vec<StudioForecastFix> {
        let times = self.series.iter().map(|(_, times)| times.as_slice());
        suggest(times, self.budget.maximum_rows, floor)
            .map(|candidate| self.combine(candidate))
            .into_iter()
            .collect()
    }

    fn raw(&self, inspection: &mut StudioForecastInspection) {
        let mut duplicates = Vec::new();
        let mut irregular = Vec::new();
        let mut gapped = Vec::new();
        let mut single = 0;
        let mut calendar = None;
        for (_, times) in self.series {
            match shape(times, self.mapping.frequency_ms) {
                Shape::Single => single += 1,
                Shape::Duplicates { distinct } => duplicates.push((times.len(), distinct)),
                Shape::Regular => {}
                Shape::Calendar(step) => calendar = calendar.or(Some(step)),
                Shape::Gapped { step, missing } => gapped.push((times, step, missing)),
                Shape::Irregular { smallest, largest } => {
                    irregular.push((times.len(), smallest, largest));
                }
            }
        }
        let bounds = series_bounds(self.series.iter().map(|(_, times)| times.as_slice()));
        inspection.first_ms = bounds.map(|bounds| bounds.0);
        inspection.last_ms = bounds.map(|bounds| bounds.1);
        let counts = self.series.iter().map(|(_, times)| times.len());
        inspection.points_min = counts.clone().min().unwrap_or(0);
        inspection.points_max = counts.max().unwrap_or(0);
        let total = self.series.len();
        let scope = |rows: usize, affected: usize| {
            if total == 1 {
                format!("{} rows", grouped(rows))
            } else {
                format!("{} rows in {affected} of {total} series", grouped(rows))
            }
        };
        if !duplicates.is_empty() {
            let rows = duplicates.iter().map(|d| d.0).sum();
            let distinct = duplicates.iter().map(|d| d.1).sum::<usize>();
            inspection.findings.push(StudioForecastFinding {
                code: StudioForecastFindingCode::DuplicateTimestamps,
                severity: StudioFindingSeverity::Error,
                message: format!(
                    "{} share only {} distinct timestamps, so one time has several values.",
                    scope(rows, duplicates.len()),
                    grouped(distinct)
                ),
                fixes: self.suggested(None),
            });
        }
        if !irregular.is_empty() {
            let rows = irregular.iter().map(|d| d.0).sum();
            let smallest = irregular.iter().map(|d| d.1).min().unwrap_or(0);
            let largest = irregular.iter().map(|d| d.2).max().unwrap_or(0);
            inspection.findings.push(StudioForecastFinding {
                code: StudioForecastFindingCode::IrregularSpacing,
                severity: StudioFindingSeverity::Error,
                message: format!(
                    "{} arrive at uneven gaps between {} and {}, so there is no fixed step to forecast.",
                    scope(rows, irregular.len()),
                    text::duration_label(smallest),
                    text::duration_label(largest)
                ),
                fixes: self.suggested(None),
            });
        }
        if let Some(&(times, step, _)) = gapped.first() {
            let missing: usize = gapped.iter().map(|g| g.2).sum();
            let intervals = gapped
                .iter()
                .map(|(times, _, missing)| times.len() + missing)
                .sum();
            let candidate = text::fixed_candidate(step);
            let origin = text::grid_origin(times[0], candidate);
            let fix = |empty| {
                self.combine_with(candidate, ForecastAggregation::Mean, Some(empty), origin)
            };
            inspection.findings.push(StudioForecastFinding {
                code: StudioForecastFindingCode::MissingIntervals,
                severity: StudioFindingSeverity::Error,
                message: format!(
                    "{} of {} intervals of {} have no rows.",
                    grouped(missing),
                    grouped(intervals),
                    text::duration_label(step)
                ),
                fixes: vec![
                    fix(ForecastEmptyIntervals::Missing),
                    fix(ForecastEmptyIntervals::Zero),
                ],
            });
        }
        if single > 0 {
            inspection
                .findings
                .push(self.single_finding(single, "points", None));
        }
        if let Some(step) = calendar {
            let label = step_label(step).label;
            inspection.findings.push(StudioForecastFinding {
                code: StudioForecastFindingCode::CalendarSpacing,
                severity: StudioFindingSeverity::Info,
                message: format!(
                    "Rows are {label} apart on the calendar; forecast dates follow the calendar."
                ),
                fixes: Vec::new(),
            });
        }
    }

    fn single_finding(
        &self,
        single: usize,
        noun: &str,
        floor: Option<Candidate>,
    ) -> StudioForecastFinding {
        let total = self.series.len();
        let mut fixes = Vec::new();
        if self.mapping.series_id.is_some() && single * 2 >= total {
            fixes.push(StudioForecastFix {
                label: "Forecast all rows as one series".into(),
                mapping: StudioForecastMappingPatch {
                    series_id: Some(None),
                    ..Default::default()
                },
            });
        }
        fixes.extend(self.suggested(floor));
        let message = if total == 1 {
            format!("The series has fewer than 2 {noun}, so there is nothing to forecast from.")
        } else {
            format!(
                "{single} of {total} series have fewer than 2 {noun}, so there is nothing to forecast from."
            )
        };
        StudioForecastFinding {
            code: StudioForecastFindingCode::SinglePointSeries,
            severity: StudioFindingSeverity::Error,
            message,
            fixes,
        }
    }

    fn resampled(
        &self,
        resample: &ForecastResample,
        inspection: &mut StudioForecastInspection,
    ) -> Result<()> {
        let grid = Grid::new(resample)?;
        let mut intervals = Vec::new();
        let (mut first, mut last) = (i64::MAX, i64::MIN);
        let mut occupied_total = 0usize;
        for (_, times) in self.series {
            let mut indexes = times
                .iter()
                .map(|time| grid.index(*time))
                .collect::<Result<Vec<_>>>()?;
            indexes.dedup();
            let (low, high) = (indexes[0], indexes[indexes.len() - 1]);
            first = first.min(low);
            last = last.max(high);
            occupied_total += indexes.len();
            intervals.push(interval_count(low, high, usize::MAX).unwrap_or(usize::MAX));
        }
        inspection.points_min = intervals.iter().copied().min().unwrap_or(0);
        inspection.points_max = intervals.iter().copied().max().unwrap_or(0);
        inspection.first_ms = grid.start(first).ok();
        inspection.last_ms = grid.start(last).ok();
        inspection.step = Some(step_label(grid.step()));
        let current = Candidate {
            every: resample.every,
            unit: resample.unit,
        };
        let single = intervals.iter().filter(|count| **count < 2).count();
        if single > 0 {
            inspection
                .findings
                .push(self.single_finding(single, "intervals", None));
        }
        let total = intervals.iter().fold(0usize, |n, c| n.saturating_add(*c));
        let empty = total.saturating_sub(occupied_total);
        if total > 0 && empty as f64 > SPARSE_SHARE * total as f64 {
            inspection.findings.push(StudioForecastFinding {
                code: StudioForecastFindingCode::SparseIntervals,
                severity: StudioFindingSeverity::Warning,
                message: format!(
                    "{} of {} intervals of {} have no rows ({}%), so much of the history is filled in.",
                    grouped(empty),
                    grouped(total),
                    unit_label(resample.every, resample.unit),
                    empty * 100 / total
                ),
                fixes: self.coarser(current, resample),
            });
        }
        Ok(())
    }

    fn coarser(&self, current: Candidate, resample: &ForecastResample) -> Vec<StudioForecastFix> {
        let times = self.series.iter().map(|(_, times)| times.as_slice());
        suggest(times, self.budget.maximum_rows, Some(current))
            .map(|candidate| {
                self.combine_with(
                    candidate,
                    resample.aggregation,
                    Some(resample.empty_intervals),
                    None,
                )
            })
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests;
