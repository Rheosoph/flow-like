import { describe, expect, it } from "vitest";
import { withAppPinned, withBotPinned } from "./use-pins";

describe("withBotPinned", () => {
	it("appends a new pin and keeps an existing one in place", () => {
		expect(withBotPinned(["a", "b"], "c", true)).toEqual(["a", "b", "c"]);
		expect(withBotPinned(["a", "b"], "a", true)).toEqual(["a", "b"]);
	});

	it("removes an unpinned bot", () => {
		expect(withBotPinned(["a", "b"], "a", false)).toEqual(["b"]);
		expect(withBotPinned(["a"], "z", false)).toEqual(["a"]);
	});
});

describe("withAppPinned", () => {
	const apps = [
		{ app_id: "x", favorite: true, pinned: true, pinned_order: 3 },
		{ app_id: "y", favorite: false, pinned: false, pinned_order: 9 },
	];

	it("pins after the highest pinned order and keeps the favorite", () => {
		expect(withAppPinned(apps, "y", true)).toMatchObject({
			app_id: "y",
			pinned: true,
			pinned_order: 4,
		});
		expect(withAppPinned(apps, "new", true)).toMatchObject({
			favorite: false,
			pinned_order: 4,
		});
	});

	it("clears the order when unpinning", () => {
		expect(withAppPinned(apps, "x", false)).toMatchObject({
			favorite: true,
			pinned: false,
			pinned_order: null,
		});
	});
});
