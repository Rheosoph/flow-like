import { describe, expect, it } from "vitest";
import {
	capitalize,
	formatMemory,
	hasInstanceInfo,
	isKnownHost,
	isKnownTier,
	roundUpMemory,
	shortRunId,
} from "./instance-info";

describe("formatMemory", () => {
	it("prints gigabytes from 1024 MB", () => {
		expect(formatMemory(1024)).toBe("1 GB");
		expect(formatMemory(2048)).toBe("2 GB");
		expect(formatMemory(10240)).toBe("10 GB");
		expect(formatMemory(1434)).toBe("1.4 GB");
	});

	it("prints megabytes below 1024 MB", () => {
		expect(formatMemory(300)).toBe("300 MB");
		expect(formatMemory(1023)).toBe("1023 MB");
		expect(formatMemory(299.6)).toBe("300 MB");
	});
});

describe("roundUpMemory", () => {
	it("rounds up to the next step", () => {
		expect(roundUpMemory(281)).toBe(300);
		expect(roundUpMemory(300)).toBe(300);
	});
});

describe("tier and host ids", () => {
	it("recognises known ids only", () => {
		expect(isKnownTier("small")).toBe(true);
		expect(isKnownTier("huge")).toBe(false);
		expect(isKnownHost("aws-lambda-arm64")).toBe(true);
		expect(isKnownHost("mainframe")).toBe(false);
	});

	it("capitalises unknown ids", () => {
		expect(capitalize("huge")).toBe("Huge");
		expect(capitalize("")).toBe("");
	});
});

describe("hasInstanceInfo", () => {
	it("is false for empty sidecars", () => {
		expect(hasInstanceInfo(null)).toBe(false);
		expect(hasInstanceInfo(undefined)).toBe(false);
		expect(hasInstanceInfo({})).toBe(false);
	});

	it("is true once any field is known", () => {
		expect(hasInstanceInfo({ tier: "small" })).toBe(true);
		expect(hasInstanceInfo({ peak_mb: 12 })).toBe(true);
		expect(hasInstanceInfo({ retry_of: "abc" })).toBe(true);
	});
});

describe("shortRunId", () => {
	it("keeps the first eight characters", () => {
		expect(shortRunId("0123456789abcdef")).toBe("01234567");
	});
});
