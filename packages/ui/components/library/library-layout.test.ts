import { describe, expect, test } from "bun:test";
import type { IApp } from "../../lib/schema/app/app";
import type { IGroup } from "../../state/backend-state/types";
import {
	ALL_FILTER,
	FAVORITES_FILTER,
	type LibraryCell,
	PINNED_SECTION,
	SUITES_SECTION,
	type SuiteGroup,
	buildCells,
	buildSections,
	gridColumns,
	insertDrawer,
	monogram,
	notchOffset,
	sectionId,
} from "./library-layout";
import type { LibraryItem } from "./library-types";

const item = (id: string, category?: string): LibraryItem =>
	({
		id,
		name: id,
		app: { id, primary_category: category } as unknown as IApp,
	}) as LibraryItem;

const suite = (id: string, members: LibraryItem[] = []): SuiteGroup => ({
	group: { id, members: [], tags: [] } as unknown as IGroup,
	items: members,
});

const keys = (cells: readonly LibraryCell[]) => cells.map((c) => c.key);
const byId = (a: LibraryItem, b: LibraryItem) => a.id.localeCompare(b.id);
const categoryOf = (i: LibraryItem) => i.app.primary_category ?? "Other";

describe("monogram", () => {
	test("first letters of the first two words", () => {
		expect(monogram("Lager Management")).toBe("LM");
		expect(monogram("  data   explorer tool ")).toBe("DE");
	});

	test("first two letters of a single word", () => {
		expect(monogram("Schichtplanung")).toBe("SC");
		expect(monogram("x")).toBe("X");
	});

	test("skips punctuation and words without letters", () => {
		expect(monogram("(Beta) — Planner")).toBe("BP");
		expect(monogram("Über straße")).toBe("ÜS");
	});

	test("falls back to a question mark", () => {
		expect(monogram("")).toBe("?");
		expect(monogram(undefined)).toBe("?");
		expect(monogram("— !")).toBe("?");
	});
});

describe("gridColumns", () => {
	test("matches auto-fill with a 220px minimum and 16px gap", () => {
		expect(gridColumns(1376)).toBe(5);
		expect(gridColumns(220)).toBe(1);
		expect(gridColumns(455)).toBe(1);
		expect(gridColumns(456)).toBe(2);
	});

	test("never returns zero", () => {
		expect(gridColumns(0)).toBe(1);
		expect(gridColumns(Number.NaN)).toBe(1);
		expect(gridColumns(100)).toBe(1);
	});
});

describe("notchOffset", () => {
	test("centres the notch on the column", () => {
		expect(notchOffset(0, 2, 456)).toBe(110 - 9);
		expect(notchOffset(1, 2, 456)).toBe(220 + 16 + 110 - 9);
	});
});

describe("buildSections", () => {
	const order = ["Business", "Communication", "Other"];

	test("pinned first, then suites, curated category order, unknown categories", () => {
		const sections = buildSections({
			pinned: [item("p", "Business")],
			items: [
				item("o", "Other"),
				item("z", "Zeta"),
				item("c", "Communication"),
				item("b", "Business"),
				item("p", "Business"),
			],
			suites: [suite("s")],
			categoryOf,
			categoryOrder: order,
		});
		expect(sections.map((s) => s.id)).toEqual([
			PINNED_SECTION,
			SUITES_SECTION,
			sectionId("Business"),
			sectionId("Communication"),
			sectionId("Other"),
			sectionId("Zeta"),
		]);
		expect(sections[2].apps.map((a) => a.id)).toEqual(["b"]);
	});

	test("leaves out empty pinned and suite sections", () => {
		const sections = buildSections({
			pinned: [],
			items: [item("a", "Other")],
			suites: [],
			categoryOf,
			categoryOrder: order,
		});
		expect(sections.map((s) => s.id)).toEqual([sectionId("Other")]);
	});
});

describe("buildCells", () => {
	const sections = buildSections({
		pinned: [item("p")],
		items: [item("b", "Business"), item("a", "Other"), item("c", "Business")],
		suites: [suite("s")],
		categoryOf,
		categoryOrder: ["Business", "Other"],
	});

	test("grouped puts a label before each section", () => {
		expect(
			keys(
				buildCells({
					sections,
					filter: ALL_FILTER,
					grouped: true,
					favorites: [],
					compare: byId,
				}),
			),
		).toEqual([
			"label:pinned",
			"app:p",
			"label:suites",
			"suite:s",
			"label:category:Business",
			"app:b",
			"app:c",
			"label:category:Other",
			"app:a",
		]);
	});

	test("ungrouped keeps pinned first, then suites, then the rest sorted", () => {
		expect(
			keys(
				buildCells({
					sections,
					filter: ALL_FILTER,
					grouped: false,
					favorites: [],
					compare: byId,
				}),
			),
		).toEqual(["app:p", "suite:s", "app:a", "app:b", "app:c"]);
	});

	test("a section filter shows only that section, without a label", () => {
		expect(
			keys(
				buildCells({
					sections,
					filter: sectionId("Business"),
					grouped: true,
					favorites: [],
					compare: byId,
				}),
			),
		).toEqual(["app:b", "app:c"]);
		expect(
			buildCells({
				sections,
				filter: sectionId("Missing"),
				grouped: true,
				favorites: [],
				compare: byId,
			}),
		).toEqual([]);
	});

	test("the favorites filter lists favorites in the given order", () => {
		expect(
			keys(
				buildCells({
					sections,
					filter: FAVORITES_FILTER,
					grouped: true,
					favorites: [item("c"), item("a")],
					compare: byId,
				}),
			),
		).toEqual(["app:c", "app:a"]);
	});
});

describe("insertDrawer", () => {
	const cells: LibraryCell[] = [
		{ kind: "app", key: "app:1", item: item("1") },
		{ kind: "suite", key: "suite:s", suite: suite("s") },
		{ kind: "app", key: "app:2", item: item("2") },
		{ kind: "app", key: "app:3", item: item("3") },
		{ kind: "app", key: "app:4", item: item("4") },
	];

	test("goes after the last cell of the open suite's row", () => {
		const result = insertDrawer(cells, "s", 3);
		expect(keys(result)).toEqual([
			"app:1",
			"suite:s",
			"app:2",
			"drawer:s",
			"app:3",
			"app:4",
		]);
		const drawer = result[3];
		expect(drawer.kind === "drawer" && drawer.column).toBe(1);
		expect(drawer.kind === "drawer" && drawer.columns).toBe(3);
	});

	test("clamps to the end when the row is short", () => {
		expect(keys(insertDrawer(cells, "s", 8)).at(-1)).toBe("drawer:s");
	});

	test("one column puts the drawer right under the card", () => {
		expect(keys(insertDrawer(cells, "s", 1)).slice(0, 3)).toEqual([
			"app:1",
			"suite:s",
			"drawer:s",
		]);
	});

	test("no open suite, or an unknown one, leaves the cells alone", () => {
		expect(keys(insertDrawer(cells, null, 3))).toEqual(keys(cells));
		expect(keys(insertDrawer(cells, "nope", 3))).toEqual(keys(cells));
	});
});
