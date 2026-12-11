import { describe, expect, test } from "bun:test";
import {
	fromSelectOption,
	toSelectOption,
	toSelectValue,
} from "./select-option-value";

describe("select option value", () => {
	test("an empty option never reaches Radix as an empty string", () => {
		expect(toSelectOption("")).not.toBe("");
		expect(fromSelectOption(toSelectOption(""))).toBe("");
	});

	test("other options pass through unchanged", () => {
		expect(toSelectOption("HTML")).toBe("HTML");
		expect(fromSelectOption("HTML")).toBe("HTML");
	});

	test("an empty value selects the empty option only when one exists", () => {
		expect(toSelectValue("", ["", "open"])).toBe(toSelectOption(""));
		expect(toSelectValue("", ["open"])).toBe("");
		expect(toSelectValue(undefined, ["", "open"])).toBe("");
		expect(toSelectValue(null, ["", "open"])).toBe("");
		expect(toSelectValue("open", ["", "open"])).toBe("open");
	});
});
