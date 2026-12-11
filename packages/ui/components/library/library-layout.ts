import type { IGroup } from "../../state/backend-state/types";
import type { LibraryItem } from "./library-types";

/** A suite plus the library items that actually resolved for its members. */
export interface SuiteGroup {
	group: IGroup;
	items: LibraryItem[];
}

export const GRID_GAP = 16;
export const GRID_MIN = 220;
export const NOTCH_SIZE = 18;
export const PINNED_SECTION = "pinned";
export const SUITES_SECTION = "suites";
export const FAVORITES_FILTER = "favorites";
export const ALL_FILTER = "all";

export type SectionKind = "pinned" | "category" | "suites";

/** One labelled run of the grid: the pinned apps, one category, or the suites. */
export interface LibrarySection {
	id: string;
	kind: SectionKind;
	/** The `IAppCategory` value, for category sections. */
	category?: string;
	apps: LibraryItem[];
	suites: SuiteGroup[];
}

/**
 * Every cell of the flowing grid. Labels take one grid cell like a card does,
 * so a category never leaves a row half empty; the suite drawer spans a row.
 */
export type LibraryCell =
	| { kind: "label"; key: string; section: LibrarySection }
	| { kind: "app"; key: string; item: LibraryItem }
	| { kind: "suite"; key: string; suite: SuiteGroup }
	| {
			kind: "drawer";
			key: string;
			suite: SuiteGroup;
			column: number;
			columns: number;
	  };

const LETTER = /[\p{L}\p{N}]/u;

/** The first letters of the first two words, else the first two letters, upper-cased. */
export function monogram(name: string | null | undefined): string {
	const words = (name ?? "")
		.trim()
		.split(/\s+/)
		.map((word) => Array.from(word).filter((char) => LETTER.test(char)))
		.filter((letters) => letters.length > 0);
	if (words.length === 0) return "?";
	const letters =
		words.length > 1 ? [words[0][0], words[1][0]] : words[0].slice(0, 2);
	return letters.join("").toLocaleUpperCase();
}

export function sectionId(category: string): string {
	return `category:${category}`;
}

/** How many `min`-wide columns an `auto-fill` grid of this width lays out. */
export function gridColumns(width: number, min = GRID_MIN, gap = GRID_GAP) {
	if (!Number.isFinite(width) || width <= 0) return 1;
	return Math.max(1, Math.floor((width + gap) / (min + gap)));
}

/** Left offset of the drawer's notch so it points at the centre of `column`. */
export function notchOffset(
	column: number,
	columns: number,
	width: number,
	gap = GRID_GAP,
): number {
	const columnWidth = (width - (columns - 1) * gap) / columns;
	return Math.round(
		column * (columnWidth + gap) + columnWidth / 2 - NOTCH_SIZE / 2,
	);
}

/**
 * Groups the library into sections: pinned first, then suites (they organize
 * apps), then categories in the curated order (unknown ones after, by name).
 * Pinned apps leave their category so no card shows twice.
 */
export function buildSections({
	pinned,
	items,
	suites,
	categoryOf,
	categoryOrder,
}: Readonly<{
	pinned: readonly LibraryItem[];
	items: readonly LibraryItem[];
	suites: readonly SuiteGroup[];
	categoryOf: (item: LibraryItem) => string;
	categoryOrder: readonly string[];
}>): LibrarySection[] {
	const pinnedIds = new Set(pinned.map((item) => item.id));
	const byCategory = new Map<string, LibraryItem[]>();
	for (const item of items) {
		if (pinnedIds.has(item.id)) continue;
		const category = categoryOf(item);
		const list = byCategory.get(category) ?? [];
		list.push(item);
		byCategory.set(category, list);
	}

	const rank = (category: string) => {
		const index = categoryOrder.indexOf(category);
		return index === -1 ? categoryOrder.length : index;
	};
	const categories = Array.from(byCategory.keys()).sort(
		(a, b) => rank(a) - rank(b) || a.localeCompare(b),
	);

	const sections: LibrarySection[] = [];
	if (pinned.length > 0) {
		sections.push({
			id: PINNED_SECTION,
			kind: "pinned",
			apps: [...pinned],
			suites: [],
		});
	}
	if (suites.length > 0) {
		sections.push({
			id: SUITES_SECTION,
			kind: "suites",
			apps: [],
			suites: [...suites],
		});
	}
	for (const category of categories) {
		sections.push({
			id: sectionId(category),
			kind: "category",
			category,
			apps: byCategory.get(category) ?? [],
			suites: [],
		});
	}
	return sections;
}

const appCell = (item: LibraryItem): LibraryCell => ({
	kind: "app",
	key: `app:${item.id}`,
	item,
});

const suiteCell = (suite: SuiteGroup): LibraryCell => ({
	kind: "suite",
	key: `suite:${suite.group.id}`,
	suite,
});

function sectionCells(section: LibrarySection): LibraryCell[] {
	return [...section.apps.map(appCell), ...section.suites.map(suiteCell)];
}

/**
 * The grid for the current filter. Grouped "All" puts a label cell before each
 * section; ungrouped "All" keeps pinned apps first, sorts every other app as
 * one list with `compare`, and ends with the suites.
 */
export function buildCells({
	sections,
	filter,
	grouped,
	favorites,
	compare,
}: Readonly<{
	sections: readonly LibrarySection[];
	filter: string;
	grouped: boolean;
	favorites: readonly LibraryItem[];
	compare: (a: LibraryItem, b: LibraryItem) => number;
}>): LibraryCell[] {
	if (filter === FAVORITES_FILTER) return favorites.map(appCell);
	if (filter !== ALL_FILTER) {
		const section = sections.find((s) => s.id === filter);
		return section ? sectionCells(section) : [];
	}
	if (grouped) {
		return sections.flatMap((section) => [
			{ kind: "label", key: `label:${section.id}`, section } as LibraryCell,
			...sectionCells(section),
		]);
	}
	const pinned = sections.find((s) => s.kind === "pinned")?.apps ?? [];
	const rest = sections
		.filter((s) => s.kind === "category")
		.flatMap((s) => s.apps)
		.sort(compare);
	const suites = sections.flatMap((s) => s.suites);
	return [
		...pinned.map(appCell),
		...suites.map(suiteCell),
		...rest.map(appCell),
	];
}

/**
 * Puts the open suite's drawer after the last cell of the row its card sits
 * in, so the cards above and beside it never move.
 */
export function insertDrawer(
	cells: readonly LibraryCell[],
	openSuiteId: string | null,
	columns: number,
): LibraryCell[] {
	if (!openSuiteId) return [...cells];
	const at = cells.findIndex(
		(cell) => cell.kind === "suite" && cell.suite.group.id === openSuiteId,
	);
	if (at === -1) return [...cells];
	const cols = Math.max(1, columns);
	const rowEnd = Math.min(
		cells.length - 1,
		Math.floor(at / cols) * cols + cols - 1,
	);
	const opened = cells[at] as Extract<LibraryCell, { kind: "suite" }>;
	const drawer: LibraryCell = {
		kind: "drawer",
		key: `drawer:${openSuiteId}`,
		suite: opened.suite,
		column: at % cols,
		columns: cols,
	};
	return [...cells.slice(0, rowEnd + 1), drawer, ...cells.slice(rowEnd + 1)];
}
