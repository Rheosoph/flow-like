import { afterEach, describe, expect, test } from "bun:test";
import { toOrdinalNivoColors } from "./nivo-colors";

const originalCss = globalThis.CSS;

afterEach(() => {
	globalThis.CSS = originalCss;
});

function stubCssColors(valid: readonly string[]) {
	globalThis.CSS = {
		supports: (_property: string, value?: string) =>
			valid.includes(value ?? ""),
	} as typeof CSS;
}

describe("toOrdinalNivoColors", () => {
	test("wraps a known scheme name in the scheme config", () => {
		expect(toOrdinalNivoColors("paired")).toEqual({ scheme: "paired" });
		expect(toOrdinalNivoColors("blues")).toEqual({ scheme: "blues" });
	});

	test("keeps a plain CSS colour as a single colour", () => {
		stubCssColors(["#3b82f6"]);
		expect(toOrdinalNivoColors("#3b82f6")).toBe("#3b82f6");
	});

	test("drops a string that is neither a scheme nor a colour", () => {
		stubCssColors([]);
		expect(toOrdinalNivoColors("vibrant")).toBeUndefined();
	});

	test("drops objects Nivo cannot build a scale from", () => {
		expect(toOrdinalNivoColors({ scheme: "blue" })).toBeUndefined();
		expect(toOrdinalNivoColors({ Revenue: "#f00" })).toBeUndefined();
		expect(toOrdinalNivoColors({})).toBeUndefined();
	});

	test("keeps scheme and datum configs Nivo accepts", () => {
		expect(toOrdinalNivoColors({ scheme: "set2" })).toEqual({
			scheme: "set2",
		});
		expect(toOrdinalNivoColors({ datum: "data.color" })).toEqual({
			datum: "data.color",
		});
	});

	test("keeps the usable entries of a colour list", () => {
		expect(toOrdinalNivoColors(["#001", "", 3, "#eef"])).toEqual([
			"#001",
			"#eef",
		]);
		expect(toOrdinalNivoColors(["", null])).toBeUndefined();
	});

	test("passes a colour function through and drops empty values", () => {
		const pick = () => "#000";
		expect(toOrdinalNivoColors(pick)).toBe(pick);
		expect(toOrdinalNivoColors(undefined)).toBeUndefined();
		expect(toOrdinalNivoColors(null)).toBeUndefined();
	});
});
