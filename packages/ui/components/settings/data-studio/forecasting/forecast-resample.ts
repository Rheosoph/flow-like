import type {
	ForecastAggregation,
	ForecastIntervalUnit,
	ForecastResample,
	StudioForecastFinding,
	StudioForecastInspection,
	StudioForecastMappingPatch,
} from "../../../../state/backend-state/query-state";
import { formatForecastTime } from "./forecast-data";

export const FIXED_UNIT_MS = {
	millisecond: 1,
	second: 1000,
	minute: 60_000,
	hour: 3_600_000,
	day: 86_400_000,
	week: 604_800_000,
} as const;

export type FixedIntervalUnit = keyof typeof FIXED_UNIT_MS;

export const FIXED_UNITS = Object.keys(FIXED_UNIT_MS) as FixedIntervalUnit[];

export const INTERVAL_UNITS: readonly ForecastIntervalUnit[] = [
	...FIXED_UNITS,
	"month",
	"quarter",
	"year",
];

export const AGGREGATION_LABELS: Record<ForecastAggregation, string> = {
	sum: "Sum",
	mean: "Average",
	min: "Min",
	max: "Max",
	first: "First",
	last: "Last",
	count: "Count of rows",
};

export const EMPTY_INTERVAL_LABELS = {
	missing: "Leave empty (missing)",
	zero: "Count as 0",
} as const;

export const DEFAULT_RESAMPLE: ForecastResample = {
	every: 1,
	unit: "second",
	aggregation: "mean",
	empty_intervals: "missing",
};

export function unitLabel(unit: ForecastIntervalUnit, count = 1): string {
	return count === 1 ? unit : `${unit}s`;
}

export function intervalLabel(every: number, unit: ForecastIntervalUnit) {
	return `${every} ${unitLabel(unit, every)}`;
}

export function isFixedUnit(
	unit: ForecastIntervalUnit,
): unit is FixedIntervalUnit {
	return unit in FIXED_UNIT_MS;
}

export function intervalToMs(every: number, unit: FixedIntervalUnit): number {
	return every * FIXED_UNIT_MS[unit];
}

export function msToInterval(ms: number): {
	every: number;
	unit: FixedIntervalUnit;
} {
	for (const unit of [...FIXED_UNITS].reverse()) {
		const size = FIXED_UNIT_MS[unit];
		if (ms >= size && ms % size === 0) return { every: ms / size, unit };
	}
	return { every: ms, unit: "millisecond" };
}

export function resampleSummary(resample: ForecastResample): string {
	const aggregation = AGGREGATION_LABELS[resample.aggregation].toLowerCase();
	const empty =
		resample.aggregation === "count" || resample.empty_intervals === "zero"
			? "empty intervals count as 0"
			: "empty intervals stay missing";
	return `Combined per ${intervalLabel(resample.every, resample.unit)} (${aggregation}); ${empty}`;
}

export function intervalOverrideSummary(frequencyMs: number): string {
	const { every, unit } = msToInterval(frequencyMs);
	return `Every ${intervalLabel(every, unit)}`;
}

export interface ForecastTuning {
	resample: ForecastResample | null;
	seriesId: string;
	frequency: string;
}

/**
 * Present patch fields replace, null clears. A new resample drops the fixed
 * interval override (and vice versa) because the engine rejects both together.
 */
export function applyMappingPatch(
	tuning: ForecastTuning,
	patch: StudioForecastMappingPatch,
): ForecastTuning {
	const next = { ...tuning };
	if (patch.resample !== undefined) {
		next.resample = patch.resample;
		if (patch.resample && patch.frequency_ms === undefined) next.frequency = "";
	}
	if (patch.series_id !== undefined) next.seriesId = patch.series_id ?? "";
	if (patch.frequency_ms !== undefined) {
		next.frequency = patch.frequency_ms ? String(patch.frequency_ms) : "";
		if (patch.frequency_ms && patch.resample === undefined)
			next.resample = null;
	}
	return next;
}

export function changeResample(
	current: ForecastResample,
	change: Partial<ForecastResample>,
): ForecastResample {
	const next = { ...current, ...change };
	if (next.every === current.every && next.unit === current.unit) return next;
	const { origin_ms: _origin, ...withoutOrigin } = next;
	return withoutOrigin;
}

export function pointsLabel(inspection: StudioForecastInspection): string {
	const { points_min: min, points_max: max, series } = inspection;
	const count = min === max ? `${min}` : `${min} to ${max}`;
	const noun = min === max && min === 1 ? "point" : "points";
	return series > 1 ? `${count} ${noun} per series` : `${count} ${noun}`;
}

export function readySummary(inspection: StudioForecastInspection): string {
	const parts = [pointsLabel(inspection)];
	if (inspection.step) parts.push(`one every ${inspection.step.label}`);
	let text = parts.join(", ");
	if (inspection.first_ms != null && inspection.last_ms != null)
		text += `, from ${formatForecastTime(inspection.first_ms, true)} to ${formatForecastTime(inspection.last_ms, true)} UTC`;
	return `${text}.`;
}

export function blockingFinding(
	inspection: StudioForecastInspection,
): StudioForecastFinding | undefined {
	if (inspection.ready) return undefined;
	return inspection.findings.find((finding) => finding.severity === "error");
}

export function blockingReason(inspection: StudioForecastInspection | null) {
	if (!inspection || inspection.ready) return null;
	return (
		blockingFinding(inspection)?.message ??
		"The data is not ready to forecast yet."
	);
}

export function isBadRequestError(error: unknown): boolean {
	if (error && typeof error === "object") {
		const { status, code } = error as { status?: unknown; code?: unknown };
		if (status === 400 || code === "BAD_REQUEST") return true;
	}
	const message = error instanceof Error ? error.message : String(error);
	return /BAD_REQUEST|HTTP_400/.test(message);
}
