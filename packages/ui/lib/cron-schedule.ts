import { CronExpressionParser } from "cron-parser";

const INTERVAL_SAMPLE = 64;

export const BUSINESS_DAYS = "1-5";
export const DEFAULT_BUSINESS_FROM = 8;
export const DEFAULT_BUSINESS_TO = 18;

/**
 * Smallest gap in seconds between the next occurrences of a recurring expression, measured on
 * the wall clock of `timezone` so a daily schedule stays 24 h across a DST shift. Where the
 * wall clock repeats or stalls the elapsed time is used. Mirrors the API's plan check.
 */
export function minCronIntervalSecs(
	expression: string,
	timezone: string,
	from: Date = new Date(),
): number | null {
	if (!expression.trim()) return null;
	try {
		const it = CronExpressionParser.parse(expression, {
			tz: timezone,
			currentDate: from,
		});
		let previous: { wall: number; elapsed: number } | undefined;
		let min = Number.POSITIVE_INFINITY;
		for (let i = 0; i < INTERVAL_SAMPLE; i++) {
			if (!it.hasNext()) break;
			const next = it.next();
			const current = {
				wall: Date.UTC(
					next.getFullYear(),
					next.getMonth(),
					next.getDate(),
					next.getHours(),
					next.getMinutes(),
					next.getSeconds(),
				),
				elapsed: next.getTime(),
			};
			if (previous) {
				const gap = Math.max(
					current.wall - previous.wall,
					current.elapsed - previous.elapsed,
				);
				min = Math.min(min, gap / 1000);
			}
			previous = current;
		}
		return Number.isFinite(min) ? min : null;
	} catch {
		return null;
	}
}

export interface BusinessHours {
	from: number;
	to: number;
}

/** Index of the hour and day-of-week fields for a 5- or 6-field expression. */
function fieldOffset(parts: string[]): number | null {
	if (parts.length === 6) return 1;
	if (parts.length === 5) return 0;
	return null;
}

export type BusinessHoursState =
	| { kind: "on"; hours: BusinessHours }
	| { kind: "off" }
	| { kind: "unavailable" };

/**
 * The step of a `*\/N` minute field the hub may start a few minutes into each interval, or
 * `null`. Mirrors `offset_minute_step` in the sinks crate.
 */
export function hostedMinuteStep(expression: string): number | null {
	const parts = expression.trim().split(/\s+/);
	const minute =
		parts.length === 6 ? parts[1] : parts.length === 5 ? parts[0] : null;
	const step = /^\*\/(\d+)$/.exec(minute ?? "");
	if (!step) return null;
	const n = Number(step[1]);
	return n >= 2 && n <= 30 && 60 % n === 0 ? n : null;
}

/**
 * `on` when the hour field is a range and weekdays are 1-5; `off` when the hour is `*` or a
 * range and weekdays are `*` or 1-5, so switching it on cannot make the schedule run more
 * often; `unavailable` otherwise, including a single hour, which a range would multiply.
 */
export function readBusinessHours(expression: string): BusinessHoursState {
	const parts = expression.trim().split(/\s+/);
	const offset = fieldOffset(parts);
	if (offset === null) return { kind: "unavailable" };
	const hour = parts[offset + 1];
	const dow = parts[offset + 4];

	const range = /^(\d{1,2})-(\d{1,2})$/.exec(hour);
	if (range && dow === BUSINESS_DAYS) {
		const from = Number(range[1]);
		const last = Number(range[2]);
		if (from <= last && last <= 23) {
			return { kind: "on", hours: { from, to: last + 1 } };
		}
		return { kind: "unavailable" };
	}

	const hourPlain = hour === "*" || range !== null;
	const dowPlain = dow === "*" || dow === BUSINESS_DAYS;
	return hourPlain && dowPlain ? { kind: "off" } : { kind: "unavailable" };
}

/** Keeps seconds, minute, day-of-month and month; sets hours to `from-(to-1)` on Mon-Fri. */
export function applyBusinessHours(
	expression: string,
	{ from, to }: BusinessHours,
): string {
	const parts = expression.trim().split(/\s+/);
	const offset = fieldOffset(parts);
	if (offset === null || !(from >= 0 && to <= 24 && from < to)) {
		return expression;
	}
	parts[offset + 1] = `${from}-${to - 1}`;
	parts[offset + 4] = BUSINESS_DAYS;
	return parts.join(" ");
}

export function clearBusinessHours(expression: string): string {
	const parts = expression.trim().split(/\s+/);
	const offset = fieldOffset(parts);
	if (offset === null) return expression;
	parts[offset + 1] = "*";
	parts[offset + 4] = "*";
	return parts.join(" ");
}
