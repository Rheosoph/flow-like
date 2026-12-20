import { expect, test } from "bun:test";
import { rankStartApps } from "./start-apps";

const use = (appId: string, openCount: number, lastOpenedAt: string) => ({
	appId,
	openCount,
	lastOpenedAt,
});

test("pinned apps come first, in pin order", () => {
	const picks = rankStartApps({
		pinned: ["c", "a"],
		recent: [use("b", 9, "2026-12-18T10:00:00Z")],
		library: ["a", "b", "c", "d"],
	});
	expect(picks.map((pick) => [pick.appId, pick.reason])).toEqual([
		["c", "pinned"],
		["a", "pinned"],
		["b", "used"],
	]);
});

test("then the most opened apps, the latest first on a tie", () => {
	const picks = rankStartApps({
		pinned: [],
		recent: [
			use("a", 2, "2026-12-18T10:00:00Z"),
			use("b", 5, "2026-12-01T10:00:00Z"),
			use("c", 2, "2026-12-19T10:00:00Z"),
		],
		library: ["a", "b", "c"],
	});
	expect(picks.map((pick) => pick.appId)).toEqual(["b", "c", "a"]);
	expect(picks[0].openCount).toBe(5);
});

test("the library fills up, and apps outside the profile never show", () => {
	const picks = rankStartApps({
		pinned: ["gone"],
		recent: [use("removed", 4, "2026-12-18T10:00:00Z")],
		library: ["x", "y"],
		limit: 3,
	});
	expect(picks).toEqual([
		{ appId: "x", reason: "library" },
		{ appId: "y", reason: "library" },
	]);
});

test("an app shows once", () => {
	const picks = rankStartApps({
		pinned: ["a"],
		recent: [use("a", 3, "2026-12-18T10:00:00Z")],
		library: ["a"],
	});
	expect(picks).toEqual([{ appId: "a", reason: "pinned" }]);
});
