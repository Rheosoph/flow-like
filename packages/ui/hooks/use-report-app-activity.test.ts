import { describe, expect, it } from "vitest";
import {
	ACTIVITY_THROTTLE_MS,
	shouldReportActivity,
} from "./use-report-app-activity";

describe("shouldReportActivity", () => {
	const now = 1_800_000_000_000;

	it("reports an app that was never reported", () => {
		expect(shouldReportActivity(null, now)).toBe(true);
	});

	it("skips an app reported within the window", () => {
		expect(shouldReportActivity(now - 1000, now)).toBe(false);
		expect(shouldReportActivity(now - ACTIVITY_THROTTLE_MS + 1, now)).toBe(
			false,
		);
	});

	it("reports again once the window has passed", () => {
		expect(shouldReportActivity(now - ACTIVITY_THROTTLE_MS, now)).toBe(true);
	});

	it("reports when the stored value is unusable", () => {
		expect(shouldReportActivity(Number.NaN, now)).toBe(true);
		expect(shouldReportActivity(now + 5000, now)).toBe(true);
	});
});
