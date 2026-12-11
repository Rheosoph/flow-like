import { describe, expect, it } from "bun:test";
import type {
	ForecastResample,
	StudioForecastInspection,
} from "../../../../state/backend-state/query-state";
import {
	type ForecastTuning,
	applyMappingPatch,
	blockingReason,
	changeResample,
	intervalLabel,
	intervalOverrideSummary,
	intervalToMs,
	isBadRequestError,
	msToInterval,
	readySummary,
	resampleSummary,
	unitLabel,
} from "./forecast-resample";

const resample: ForecastResample = {
	every: 100,
	unit: "millisecond",
	aggregation: "sum",
	empty_intervals: "zero",
	origin_ms: 40,
};
const tuning: ForecastTuning = {
	resample: null,
	seriesId: "name",
	frequency: "1000",
};
const inspection = (
	overrides: Partial<StudioForecastInspection> = {},
): StudioForecastInspection => ({
	rows: 103,
	series: 1,
	points_min: 103,
	points_max: 103,
	step: { every: 1, unit: "second", label: "1 second" },
	first_ms: Date.UTC(2025, 0, 1),
	last_ms: Date.UTC(2025, 0, 1, 0, 1, 42),
	findings: [],
	ready: true,
	...overrides,
});

describe("units and intervals", () => {
	it("pluralizes unit labels", () => {
		expect(unitLabel("second", 1)).toBe("second");
		expect(unitLabel("millisecond", 100)).toBe("milliseconds");
		expect(intervalLabel(15, "minute")).toBe("15 minutes");
		expect(intervalLabel(1, "quarter")).toBe("1 quarter");
	});

	it("converts the override between milliseconds and the largest fitting unit", () => {
		expect(msToInterval(1)).toEqual({ every: 1, unit: "millisecond" });
		expect(msToInterval(1500)).toEqual({ every: 1500, unit: "millisecond" });
		expect(msToInterval(120_000)).toEqual({ every: 2, unit: "minute" });
		expect(msToInterval(86_400_000)).toEqual({ every: 1, unit: "day" });
		expect(msToInterval(14 * 86_400_000)).toEqual({ every: 2, unit: "week" });
		expect(intervalToMs(3, "hour")).toBe(10_800_000);
		expect(intervalOverrideSummary(300_000)).toBe("Every 5 minutes");
	});
});

describe("applyMappingPatch", () => {
	it("replaces present fields and leaves absent ones alone", () => {
		expect(applyMappingPatch(tuning, { series_id: "region" })).toEqual({
			...tuning,
			seriesId: "region",
		});
	});

	it("clears fields given as null", () => {
		expect(applyMappingPatch(tuning, { series_id: null })).toEqual({
			...tuning,
			seriesId: "",
		});
		expect(
			applyMappingPatch(
				{ ...tuning, resample },
				{ resample: null, frequency_ms: null },
			),
		).toEqual({ resample: null, seriesId: "name", frequency: "" });
	});

	it("drops the fixed interval when a resample is applied, and the reverse", () => {
		expect(applyMappingPatch(tuning, { resample })).toEqual({
			resample,
			seriesId: "name",
			frequency: "",
		});
		expect(
			applyMappingPatch({ ...tuning, resample }, { frequency_ms: 500 }),
		).toEqual({ resample: null, seriesId: "name", frequency: "500" });
	});
});

describe("changeResample", () => {
	it("keeps the grid phase for aggregation changes only", () => {
		expect(changeResample(resample, { aggregation: "mean" }).origin_ms).toBe(
			40,
		);
		expect(changeResample(resample, { every: 200 })).not.toHaveProperty(
			"origin_ms",
		);
		expect(changeResample(resample, { unit: "second" })).not.toHaveProperty(
			"origin_ms",
		);
	});
});

describe("summaries", () => {
	it("describes the combine step", () => {
		expect(resampleSummary(resample)).toBe(
			"Combined per 100 milliseconds (sum); empty intervals count as 0",
		);
		expect(
			resampleSummary({
				...resample,
				aggregation: "mean",
				empty_intervals: "missing",
			}),
		).toBe(
			"Combined per 100 milliseconds (average); empty intervals stay missing",
		);
	});

	it("summarizes a ready check", () => {
		expect(readySummary(inspection())).toMatch(
			/^103 points, one every 1 second, from .+ to .+ UTC\.$/,
		);
		expect(
			readySummary(
				inspection({
					series: 3,
					points_min: 10,
					points_max: 12,
					step: null,
					first_ms: null,
				}),
			),
		).toBe("10 to 12 points per series.");
	});

	it("blocks with the first error message only while not ready", () => {
		const findings = [
			{ code: "short_history", severity: "warning", message: "Short" },
			{ code: "duplicate_timestamps", severity: "error", message: "Dupes" },
		] as StudioForecastInspection["findings"];
		expect(blockingReason(inspection({ ready: false, findings }))).toBe(
			"Dupes",
		);
		expect(blockingReason(inspection({ ready: true, findings }))).toBeNull();
		expect(blockingReason(inspection({ ready: false }))).toMatch(/not ready/);
		expect(blockingReason(null)).toBeNull();
	});
});

describe("isBadRequestError", () => {
	it("recognizes API and message based 400s", () => {
		expect(isBadRequestError({ status: 400 })).toBe(true);
		expect(isBadRequestError({ code: "BAD_REQUEST" })).toBe(true);
		expect(isBadRequestError(new Error("[BAD_REQUEST] nope"))).toBe(true);
		expect(isBadRequestError(new Error("[HTTP_500] boom"))).toBe(false);
		expect(isBadRequestError("offline")).toBe(false);
	});
});
