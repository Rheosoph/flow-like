import { describe, expect, test } from "bun:test";
import { pageViewportLengths } from "./page-viewport";

describe("page viewport lengths", () => {
	test("rewrites every viewport-height unit and keeps it as the fallback", () => {
		expect(pageViewportLengths("100dvh")).toBe(
			"calc(100 * var(--fl-page-vh, 1dvh))",
		);
		expect(pageViewportLengths("min(80VH, 40rem)")).toBe(
			"min(calc(80 * var(--fl-page-vh, 1VH)), 40rem)",
		);
		expect(pageViewportLengths("0 0 -12.5lvh .5svh")).toBe(
			"0 0 calc(-12.5 * var(--fl-page-vh, 1lvh)) calc(.5 * var(--fl-page-vh, 1svh))",
		);
	});

	test("leaves other units, identifiers and urls alone", () => {
		for (const value of [
			"100vw",
			"50%",
			"var(--sheet-100vh)",
			"url(/hero-100vh.png) center",
			"calc(100dvb - 1rem)",
		]) {
			expect(pageViewportLengths(value)).toBe(value);
		}
	});
});
