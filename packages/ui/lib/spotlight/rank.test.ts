import { describe, expect, test } from "bun:test";
import {
	highlightParts,
	isQuestion,
	rankItems,
	scoreItem,
	toTerms,
} from "./rank";

const item = (id: string, label: string, extra = {}) => ({
	id,
	label,
	...extra,
});

describe("toTerms", () => {
	test("lowercases, strips punctuation and diacritics", () => {
		expect(toTerms("  Größe, Übersicht?  ")).toEqual(["große", "ubersicht"]);
	});
});

describe("isQuestion", () => {
	test("a trailing question mark or a question word asks", () => {
		expect(isQuestion("why did invoices stop?")).toBe(true);
		expect(isQuestion("how do I add a table")).toBe(true);
		expect(isQuestion("summarize the run")).toBe(true);
		expect(isQuestion("lead scoring")).toBe(false);
		expect(isQuestion("")).toBe(false);
	});
});

describe("scoreItem", () => {
	test("label prefix beats word start beats substring beats context", () => {
		const terms = ["lead"];
		const prefix = scoreItem(item("a", "Leads table"), terms);
		const word = scoreItem(item("b", "Score leads"), terms);
		const inside = scoreItem(item("c", "Misleading"), terms);
		const context = scoreItem(
			item("d", "Pipeline", { context: "Lead CRM" }),
			terms,
		);
		expect(prefix).toBeGreaterThan(word);
		expect(word).toBeGreaterThan(inside);
		expect(inside).toBeGreaterThan(context);
		expect(context).toBeGreaterThan(0);
	});

	test("every term must match unless loose", () => {
		const entry = item("a", "Lead scoring");
		expect(scoreItem(entry, ["lead", "invoice"])).toBe(0);
		expect(scoreItem(entry, ["lead", "invoice"], true)).toBeGreaterThan(0);
	});

	test("a scattered subsequence still matches, weakly", () => {
		expect(scoreItem(item("a", "Lead scoring"), ["ldsc"])).toBe(12);
	});
});

describe("rankItems", () => {
	test("relevance first, boost only breaks near ties", () => {
		const items = [
			item("often", "Invoice settings"),
			item("exact", "Leads"),
			item("weak", "Pipeline", { keywords: ["leads"] }),
		];
		const ranked = rankItems(items, "lead", {
			boost: (entry) => (entry.id === "weak" ? 24 : 0),
		});
		expect(ranked.map((entry) => entry.id)).toEqual(["exact", "weak"]);
	});

	test("loose mode ignores filler words", () => {
		const items = [item("a", "Invoice inbox"), item("b", "Weather")];
		expect(
			rankItems(items, "why did the invoice inbox stop", { loose: true }).map(
				(entry) => entry.id,
			),
		).toEqual(["a"]);
	});

	test("keeps the given order for equal scores", () => {
		const items = [item("1", "Board A"), item("2", "Board B")];
		expect(rankItems(items, "board").map((entry) => entry.id)).toEqual([
			"1",
			"2",
		]);
	});
});

describe("highlightParts", () => {
	test("marks the word-start match", () => {
		expect(highlightParts("Misleading leads", "lead")).toEqual([
			{ text: "Misleading ", hit: false },
			{ text: "lead", hit: true },
			{ text: "s", hit: false },
		]);
	});

	test("no query, no highlight", () => {
		expect(highlightParts("Board", "")).toEqual([
			{ text: "Board", hit: false },
		]);
	});
});
