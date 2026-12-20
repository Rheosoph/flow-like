import { afterEach, describe, expect, it } from "vitest";
import {
	availableHandleSpots,
	handleSpotKey,
	nearestHandleSpot,
	parseHandleSpot,
	readHandleSpot,
	resolveHandleSpot,
	writeHandleSpot,
} from "./app-handle-spot";

afterEach(() => localStorage.clear());

describe("resolveHandleSpot", () => {
	it("starts in the right ear, or on the left edge without ears", () => {
		expect(resolveHandleSpot(null, true)).toBe("ear-right");
		expect(resolveHandleSpot(null, false)).toBe("edge-left");
	});

	it("keeps the chosen spot, moving an ear to the left edge without ears", () => {
		expect(resolveHandleSpot("edge-right", true)).toBe("edge-right");
		expect(resolveHandleSpot("edge-right", false)).toBe("edge-right");
		expect(resolveHandleSpot("ear-left", true)).toBe("ear-left");
		expect(resolveHandleSpot("ear-left", false)).toBe("edge-left");
		expect(resolveHandleSpot("ear-right", false)).toBe("edge-left");
	});
});

describe("availableHandleSpots", () => {
	it("offers the ears only where the status bar has them", () => {
		expect(availableHandleSpots(true)).toEqual([
			"ear-right",
			"ear-left",
			"edge-left",
			"edge-right",
		]);
		expect(availableHandleSpots(false)).toEqual(["edge-left", "edge-right"]);
	});
});

describe("nearestHandleSpot", () => {
	it("lands on the spot closest to where the handle is let go", () => {
		const centers = new Map([
			["ear-right", { x: 350, y: 50 }],
			["edge-right", { x: 387, y: 320 }],
			["edge-left", { x: 3, y: 320 }],
		] as const);
		expect(nearestHandleSpot({ x: 40, y: 400 }, centers)).toBe("edge-left");
		expect(nearestHandleSpot({ x: 300, y: 90 }, centers)).toBe("ear-right");
		expect(nearestHandleSpot({ x: 0, y: 0 }, new Map())).toBeNull();
	});
});

describe("stored spot", () => {
	it("is kept per app and ignores values it does not know", () => {
		writeHandleSpot("helpdesk", "edge-left");
		expect(readHandleSpot("helpdesk")).toBe("edge-left");
		expect(readHandleSpot("crm")).toBeNull();
		localStorage.setItem(handleSpotKey("crm"), "bottom");
		expect(readHandleSpot("crm")).toBeNull();
		expect(parseHandleSpot("ear-left")).toBe("ear-left");
	});
});
