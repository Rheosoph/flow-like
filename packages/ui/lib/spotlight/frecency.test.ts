import { describe, expect, test } from "bun:test";
import { frecencyBoost, recordUse } from "./frecency";

const DAY = 86_400_000;

describe("frecencyBoost", () => {
	test("grows with use and stays bounded", () => {
		const now = 10 * DAY;
		const once = frecencyBoost({ count: 1, lastUsed: now }, now);
		const often = frecencyBoost({ count: 50, lastUsed: now }, now);
		const always = frecencyBoost({ count: 100_000, lastUsed: now }, now);
		expect(often).toBeGreaterThan(once);
		expect(always).toBeLessThanOrEqual(24);
	});

	test("decays: what was used last month fades", () => {
		const now = 60 * DAY;
		const fresh = frecencyBoost({ count: 10, lastUsed: now }, now);
		const stale = frecencyBoost({ count: 10, lastUsed: now - 28 * DAY }, now);
		expect(stale).toBeLessThan(fresh / 8);
	});

	test("unknown items get nothing", () => {
		expect(frecencyBoost(undefined)).toBe(0);
	});
});

describe("recordUse", () => {
	test("counts and stamps", () => {
		const first = recordUse({}, "a", 1);
		const second = recordUse(first, "a", 2);
		expect(second.a).toEqual({ count: 2, lastUsed: 2 });
	});

	test("forgets the stalest entries past the cap", () => {
		let entries = {};
		for (let i = 0; i < 305; i++) entries = recordUse(entries, `item-${i}`, i);
		expect(Object.keys(entries)).toHaveLength(300);
		expect(entries).not.toHaveProperty("item-0");
		expect(entries).toHaveProperty("item-304");
	});
});
