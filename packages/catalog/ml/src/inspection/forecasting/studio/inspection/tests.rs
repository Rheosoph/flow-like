use super::*;
use flow_like_types::json::json;

const DAY: i64 = 86_400_000;
const HOUR: i64 = 3_600_000;

fn mapping(series_id: Option<&str>) -> ForecastTableMapping {
    ForecastTableMapping {
        timestamp: "time".into(),
        timestamp_format: None,
        series_id: series_id.map(Into::into),
        targets: vec!["value".into()],
        past_covariates: vec![],
        known_covariates: vec![],
        frequency_ms: None,
        resample: None,
    }
}

fn request(mapping: ForecastTableMapping, horizon: usize) -> StudioForecastInspectRequest {
    StudioForecastInspectRequest {
        sql: "SELECT * FROM lab".into(),
        params: json!({}),
        mapping,
        horizon,
        future_sql: None,
        future_params: json!({}),
        budget: TableBudget::default(),
    }
}

fn inspect(
    rows: &[Value],
    mapping: &ForecastTableMapping,
    horizon: usize,
) -> StudioForecastInspection {
    inspect_forecast(
        &request(mapping.clone(), horizon),
        TableBudget::default(),
        (rows.to_vec(), BTreeMap::new()),
        None,
    )
    .unwrap()
}

fn finding(
    inspection: &StudioForecastInspection,
    code: StudioForecastFindingCode,
) -> &StudioForecastFinding {
    inspection
        .findings
        .iter()
        .find(|finding| finding.code == code)
        .unwrap_or_else(|| panic!("no {code:?} in {:#?}", inspection.findings))
}

fn has(inspection: &StudioForecastInspection, code: StudioForecastFindingCode) -> bool {
    inspection
        .findings
        .iter()
        .any(|finding| finding.code == code)
}

fn applied(mapping: &ForecastTableMapping, fix: &StudioForecastFix) -> ForecastTableMapping {
    let mut mapping = mapping.clone();
    fix.mapping.apply(&mut mapping);
    mapping
}

struct Noise(u64);

impl Noise {
    fn next(&mut self, below: u64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % below) as i64
    }
}

fn row(time: i64, value: i64) -> Value {
    json!({"time": time, "value": value})
}

#[test]
fn jittery_twelve_millisecond_rows_suggest_a_summed_hundred_millisecond_interval() {
    let mut noise = Noise(7);
    let mut time = 1_000_000;
    let rows = (0..1000)
        .map(|_| {
            time += 11 + noise.next(4);
            row(time, 1 + noise.next(10))
        })
        .collect::<Vec<_>>();
    let mapping = mapping(None);
    let inspection = inspect(&rows, &mapping, 24);
    assert!(!inspection.ready);
    let found = finding(&inspection, StudioForecastFindingCode::IrregularSpacing);
    assert_eq!(found.severity, StudioFindingSeverity::Error);
    assert_eq!(
        found.message,
        "1,000 rows arrive at uneven gaps between 11 ms and 14 ms, so there is no fixed step to forecast."
    );
    let fix = &found.fixes[0];
    assert_eq!(
        fix.label,
        "Combine rows per 100 ms (sum); empty milliseconds count as 0"
    );
    assert_eq!(
        fix.mapping.resample,
        Some(Some(ForecastResample {
            every: 100,
            unit: ForecastIntervalUnit::Millisecond,
            aggregation: ForecastAggregation::Sum,
            empty_intervals: ForecastEmptyIntervals::Zero,
            origin_ms: None,
        }))
    );
    let fixed = inspect(&rows, &applied(&mapping, fix), 24);
    assert!(fixed.ready, "{:#?}", fixed.findings);
    assert_eq!(fixed.step.as_ref().unwrap().label, "100 ms");
}

#[test]
fn a_few_empty_hundred_millisecond_intervals_are_filled_with_zero() {
    let mut noise = Noise(11);
    let rows = (0..1020)
        .filter(|tick| tick % 51 != 25)
        .map(|tick| row(500_000 + tick * 100 + noise.next(6), 1 + noise.next(10)))
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1000);
    let mapping = mapping(None);
    let inspection = inspect(&rows, &mapping, 24);
    let found = finding(&inspection, StudioForecastFindingCode::IrregularSpacing);
    let resample = found.fixes[0].mapping.resample.clone().unwrap().unwrap();
    assert_eq!(
        (resample.every, resample.unit),
        (100, ForecastIntervalUnit::Millisecond)
    );
    assert_eq!(resample.aggregation, ForecastAggregation::Sum);
    assert_eq!(resample.empty_intervals, ForecastEmptyIntervals::Zero);
    let fixed = inspect(&rows, &applied(&mapping, &found.fixes[0]), 24);
    assert!(fixed.ready);
    assert_eq!(fixed.points_min, 1020);
    assert!(!has(&fixed, StudioForecastFindingCode::SparseIntervals));
}

#[test]
fn rows_sharing_a_timestamp_offer_a_resample() {
    let rows = (0..600)
        .map(|index| row(1_000 + index / 3, index))
        .collect::<Vec<_>>();
    let mapping = mapping(None);
    let inspection = inspect(&rows, &mapping, 24);
    let found = finding(&inspection, StudioForecastFindingCode::DuplicateTimestamps);
    assert_eq!(found.severity, StudioFindingSeverity::Error);
    assert!(
        found
            .message
            .contains("600 rows share only 200 distinct timestamps")
    );
    let fixed = inspect(&rows, &applied(&mapping, &found.fixes[0]), 24);
    assert!(fixed.ready, "{:#?}", fixed.findings);
}

#[test]
fn known_covariates_drop_resample_fixes_and_say_why() {
    let rows = (0..600)
        .map(|index| json!({"time": 1_000 + index / 3, "value": index, "price": 1.0}))
        .collect::<Vec<_>>();
    let mut mapping = mapping(None);
    mapping.known_covariates = vec!["price".into()];
    let inspection = inspect(&rows, &mapping, 24);
    let found = finding(&inspection, StudioForecastFindingCode::DuplicateTimestamps);
    assert!(
        found
            .fixes
            .iter()
            .all(|fix| !matches!(fix.mapping.resample, Some(Some(_))))
    );
    assert!(found.message.contains("known future covariates"));
}

#[test]
fn an_hourly_series_with_missing_hours_offers_fill_choices_on_its_grid() {
    let origin = HOUR / 2;
    let rows = (0..200)
        .filter(|hour| ![40, 41, 90, 150].contains(hour))
        .map(|hour| row(origin + hour * HOUR, hour))
        .collect::<Vec<_>>();
    let mapping = mapping(None);
    let inspection = inspect(&rows, &mapping, 24);
    let found = finding(&inspection, StudioForecastFindingCode::MissingIntervals);
    assert_eq!(found.message, "4 of 200 intervals of 1 hour have no rows.");
    assert_eq!(found.fixes.len(), 2);
    let first = found.fixes[0].mapping.resample.clone().unwrap().unwrap();
    assert_eq!((first.every, first.unit), (1, ForecastIntervalUnit::Hour));
    assert_eq!(first.aggregation, ForecastAggregation::Mean);
    assert_eq!(first.empty_intervals, ForecastEmptyIntervals::Missing);
    assert_eq!(first.origin_ms, Some(origin));
    let second = found.fixes[1].mapping.resample.clone().unwrap().unwrap();
    assert_eq!(second.empty_intervals, ForecastEmptyIntervals::Zero);
    for fix in &found.fixes {
        assert!(inspect(&rows, &applied(&mapping, fix), 24).ready);
    }
}

#[test]
fn a_series_id_unique_per_row_suggests_clearing_it() {
    let rows = (0..50)
        .map(|index| json!({"time": index * 1000, "value": index, "id": format!("row-{index}")}))
        .collect::<Vec<_>>();
    let mapping = mapping(Some("id"));
    let inspection = inspect(&rows, &mapping, 4);
    let found = finding(&inspection, StudioForecastFindingCode::SinglePointSeries);
    assert_eq!(
        found.message,
        "50 of 50 series have fewer than 2 points, so there is nothing to forecast from."
    );
    assert_eq!(found.fixes[0].label, "Forecast all rows as one series");
    assert_eq!(
        found.fixes[0].mapping,
        StudioForecastMappingPatch {
            series_id: Some(None),
            ..Default::default()
        }
    );
    let fixed = inspect(&rows, &applied(&mapping, &found.fixes[0]), 4);
    assert!(fixed.ready, "{:#?}", fixed.findings);
    assert_eq!(fixed.series, 1);
}

#[test]
fn monthly_rows_on_the_first_are_ready_with_a_calendar_note() {
    let rows = (0..60)
        .map(|month| {
            let date = chrono::NaiveDate::from_ymd_opt(2020 + month / 12, month as u32 % 12 + 1, 1)
                .unwrap();
            row(
                date.and_time(chrono::NaiveTime::MIN)
                    .and_utc()
                    .timestamp_millis(),
                month as i64,
            )
        })
        .collect::<Vec<_>>();
    let inspection = inspect(&rows, &mapping(None), 12);
    assert!(inspection.ready, "{:#?}", inspection.findings);
    let found = finding(&inspection, StudioForecastFindingCode::CalendarSpacing);
    assert_eq!(found.severity, StudioFindingSeverity::Info);
    assert!(found.fixes.is_empty());
    assert_eq!(inspection.step.as_ref().unwrap().label, "1 month");
    assert_eq!(inspection.points_min, 60);
}

#[test]
fn history_shorter_than_two_horizons_is_a_warning() {
    let rows = (0..10)
        .map(|index| row(index * 1000, index))
        .collect::<Vec<_>>();
    let inspection = inspect(&rows, &mapping(None), 24);
    assert!(inspection.ready);
    let found = finding(&inspection, StudioForecastFindingCode::ShortHistory);
    assert_eq!(found.severity, StudioFindingSeverity::Warning);
    assert!(found.message.contains("10 points") && found.message.contains("horizon is 24"));
}

#[test]
fn text_in_a_target_surfaces_the_engine_message() {
    let mut rows = (0..10)
        .map(|index| row(index * 1000, index))
        .collect::<Vec<_>>();
    rows[3]["value"] = json!("n/a");
    let inspection = inspect(&rows, &mapping(None), 2);
    assert!(!inspection.ready);
    let found = finding(&inspection, StudioForecastFindingCode::PrepareFailed);
    assert!(
        found
            .message
            .contains("Forecast column 'value' must contain finite numbers")
    );
    assert!(found.fixes.is_empty());
}

#[test]
fn mostly_empty_intervals_suggest_a_coarser_one() {
    let rows = [0, 1, 60, 61, 120, 121, 180]
        .map(|second| row(second * 1000, 1))
        .to_vec();
    let mut mapping = mapping(None);
    mapping.resample = Some(ForecastResample {
        every: 1,
        unit: ForecastIntervalUnit::Second,
        aggregation: ForecastAggregation::Sum,
        empty_intervals: ForecastEmptyIntervals::Zero,
        origin_ms: None,
    });
    let inspection = inspect(&rows, &mapping, 2);
    let found = finding(&inspection, StudioForecastFindingCode::SparseIntervals);
    assert_eq!(found.severity, StudioFindingSeverity::Warning);
    assert!(
        found
            .message
            .starts_with("174 of 181 intervals of 1 second have no rows")
    );
    let better = found.fixes[0].mapping.resample.clone().unwrap().unwrap();
    assert_eq!(better.unit, ForecastIntervalUnit::Minute);
    assert_eq!(better.empty_intervals, ForecastEmptyIntervals::Zero);
}

#[test]
fn rows_inside_one_interval_are_a_single_point() {
    let rows = (0..5).map(|index| row(index * 10, 1)).collect::<Vec<_>>();
    let mut mapping = mapping(None);
    mapping.resample = Some(ForecastResample {
        every: 1,
        unit: ForecastIntervalUnit::Hour,
        aggregation: ForecastAggregation::Sum,
        empty_intervals: ForecastEmptyIntervals::Zero,
        origin_ms: None,
    });
    let inspection = inspect(&rows, &mapping, 2);
    assert!(!inspection.ready);
    let found = finding(&inspection, StudioForecastFindingCode::SinglePointSeries);
    assert!(found.message.contains("fewer than 2 intervals"));
    assert_eq!(found.fixes.len(), 1);
    assert_eq!(
        found.fixes[0]
            .mapping
            .resample
            .clone()
            .unwrap()
            .unwrap()
            .unit,
        ForecastIntervalUnit::Millisecond
    );
}

#[test]
fn a_fixed_frequency_cannot_be_combined_with_resample_so_fixes_clear_it() {
    let rows = (0..30)
        .map(|index| row(index * 7, index))
        .collect::<Vec<_>>();
    let mut mapping = mapping(None);
    mapping.frequency_ms = Some(1000);
    let inspection = inspect(&rows, &mapping, 2);
    let found = finding(&inspection, StudioForecastFindingCode::IrregularSpacing);
    let fix = &found.fixes[0];
    assert_eq!(fix.mapping.frequency_ms, Some(None));
    assert!(inspect(&rows, &applied(&mapping, fix), 2).ready);
}

#[test]
fn findings_come_errors_first() {
    let rows = (0..5)
        .map(|index| row(index * 1000, index))
        .collect::<Vec<_>>();
    let mut bad = rows.clone();
    bad[2]["value"] = json!("x");
    let inspection = inspect(&bad, &mapping(None), 24);
    assert_eq!(
        inspection.findings[0].severity,
        StudioFindingSeverity::Error
    );
}

#[test]
fn patches_serialize_null_for_clears_and_skip_untouched_fields() {
    let patch = StudioForecastMappingPatch {
        series_id: Some(None),
        frequency_ms: Some(Some(5)),
        ..Default::default()
    };
    let value = flow_like_types::json::to_value(&patch).unwrap();
    assert_eq!(value, json!({"series_id": null, "frequency_ms": 5}));
    let back: StudioForecastMappingPatch = flow_like_types::json::from_value(value).unwrap();
    assert_eq!(back, patch);
    let empty: StudioForecastMappingPatch = flow_like_types::json::from_value(json!({})).unwrap();
    assert_eq!(empty, StudioForecastMappingPatch::default());
}

#[test]
fn malformed_requests_are_errors_and_the_budget_is_clamped() {
    let mut bad = request(mapping(None), 2);
    bad.sql = "  ".into();
    assert!(inspect_budget(&bad).is_err());
    let mut big = request(mapping(None), 2);
    big.budget.maximum_rows = 900_000;
    assert_eq!(inspect_budget(&big).unwrap().maximum_rows, MAXIMUM_ROWS);
}

#[test]
fn day_aligned_data_needs_no_origin() {
    let rows = (0..40)
        .filter(|day| *day != 10)
        .map(|day| row(3 * DAY + day * DAY, day))
        .collect::<Vec<_>>();
    let inspection = inspect(&rows, &mapping(None), 2);
    let found = finding(&inspection, StudioForecastFindingCode::MissingIntervals);
    let resample = found.fixes[0].mapping.resample.clone().unwrap().unwrap();
    assert_eq!(
        (resample.every, resample.unit),
        (1, ForecastIntervalUnit::Day)
    );
    assert_eq!(resample.origin_ms, None);
}
