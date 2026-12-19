import { describe, expect, test } from "bun:test";
import {
	applyBusinessHours,
	clearBusinessHours,
	hostedMinuteStep,
	minCronIntervalSecs,
	readBusinessHours,
} from "./cron-schedule";

describe("hostedMinuteStep", () => {
	test("names the step of minute fields the hub may offset", () => {
		expect(hostedMinuteStep("0 */15 * * * *")).toBe(15);
		expect(hostedMinuteStep("*/5 8-17 * * 1-5")).toBe(5);
	});

	test("ignores fields the hub keeps as they are", () => {
		for (const expr of [
			"0 * * * * *",
			"0 */7 * * * *",
			"0 */1 * * * *",
			"0 */45 * * * *",
			"0 5/10 * * * *",
			"0 0 9 * * *",
			"nonsense",
		]) {
			expect(hostedMinuteStep(expr)).toBeNull();
		}
	});
});

describe("minCronIntervalSecs", () => {
	const start = new Date("2026-06-01T06:00:00Z");

	test("reads the smallest gap of 5- and 6-field expressions", () => {
		expect(minCronIntervalSecs("0 * * * * *", "UTC", start)).toBe(60);
		expect(minCronIntervalSecs("*/5 * * * *", "UTC", start)).toBe(300);
		expect(minCronIntervalSecs("0 0 9 * * 1-5", "UTC", start)).toBe(86_400);
	});

	test("a daily schedule stays 24 h across the spring DST shift", () => {
		const before = new Date("2026-03-20T00:00:00Z");
		expect(minCronIntervalSecs("0 0 9 * * *", "Europe/Berlin", before)).toBe(
			86_400,
		);
	});

	test("an hourly schedule stays one hour across the autumn DST shift", () => {
		const before = new Date("2026-10-24T10:00:00Z");
		expect(minCronIntervalSecs("0 0 * * * *", "Europe/Berlin", before)).toBe(
			3_600,
		);
	});

	test("an invalid or empty expression has no interval", () => {
		expect(minCronIntervalSecs("nope", "UTC", start)).toBeNull();
		expect(minCronIntervalSecs("  ", "UTC", start)).toBeNull();
	});
});

describe("business hours", () => {
	test("switching on rewrites hour and weekday and keeps the rest", () => {
		expect(applyBusinessHours("0 */5 * * * *", { from: 8, to: 18 })).toBe(
			"0 */5 8-17 * * 1-5",
		);
		expect(applyBusinessHours("*/10 * * * *", { from: 9, to: 17 })).toBe(
			"*/10 9-16 * * 1-5",
		);
		expect(applyBusinessHours("0 0 9 1 * *", { from: 0, to: 24 })).toBe(
			"0 0 0-23 1 * 1-5",
		);
	});

	test("an empty or reversed window leaves the expression alone", () => {
		expect(applyBusinessHours("0 */5 * * * *", { from: 18, to: 8 })).toBe(
			"0 */5 * * * *",
		);
		expect(applyBusinessHours("0 */5 * * * *", { from: 8, to: 8 })).toBe(
			"0 */5 * * * *",
		);
	});

	test("switching off restores every hour and day", () => {
		expect(clearBusinessHours("0 */5 8-17 * * 1-5")).toBe("0 */5 * * * *");
	});

	test("reads the window back as from and to", () => {
		expect(readBusinessHours("0 */5 8-17 * * 1-5")).toEqual({
			kind: "on",
			hours: { from: 8, to: 18 },
		});
		expect(readBusinessHours("*/5 8-17 * * 1-5")).toEqual({
			kind: "on",
			hours: { from: 8, to: 18 },
		});
	});

	test("an every-hour expression can be switched on", () => {
		expect(readBusinessHours("0 */5 * * * *")).toEqual({ kind: "off" });
		expect(readBusinessHours("0 0 * * * 1-5")).toEqual({ kind: "off" });
	});

	test("a single hour stays unavailable, a range would run it more often", () => {
		expect(readBusinessHours("0 0 9 * * *").kind).toBe("unavailable");
		expect(readBusinessHours("0 9 * * *").kind).toBe("unavailable");
	});

	test("lists, steps and other weekdays make it unavailable", () => {
		expect(readBusinessHours("0 0 */2 * * *").kind).toBe("unavailable");
		expect(readBusinessHours("0 0 9,17 * * *").kind).toBe("unavailable");
		expect(readBusinessHours("0 0 9 * * 0").kind).toBe("unavailable");
		expect(readBusinessHours("0 0 8-17 * * 0,6").kind).toBe("unavailable");
		expect(readBusinessHours("nonsense").kind).toBe("unavailable");
	});
});
