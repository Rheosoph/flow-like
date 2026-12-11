import { parseDateValue } from "../../lib/date";
import { asArray, isRecord } from "../../lib/response-shape";
import type { IApp } from "../../lib/schema/app/app";
import type { IMetadata } from "../../lib/schema/bit/bit-pack";
import type { ISystemTime } from "../../lib/schema/flow/event";

export type LibraryItem = IMetadata & { id: string; app: IApp };
export type SortMode = "recent" | "alpha";

export const COLLAPSED_ROWS = 1;
export const CARD_MIN_W_DESKTOP = 224;
export const CARD_MIN_W_MOBILE = 200;

export { CATEGORY_COLORS } from "../../lib/category-meta";

/** Apps the user never ordered sort after every app that carries an explicit rank. */
const UNRANKED = Number.MAX_SAFE_INTEGER;

/**
 * Last-resort tie-break. Every comparator below ends here so that two items can
 * never compare equal: `Array.prototype.sort` would otherwise fall back to the
 * input order, and the apps list arrives in a different order depending on
 * whether it came from local storage or from a remote sync.
 */
function byIdentity(a: LibraryItem, b: LibraryItem): number {
	const byName = (a.name ?? "").localeCompare(b.name ?? "");
	if (byName !== 0) return byName;
	return a.id.localeCompare(b.id);
}

/** Newest first. Seconds then nanos, because the pair exceeds safe integer range if combined. */
function byTimestamp(a?: ISystemTime, b?: ISystemTime): number {
	const bySecs = (b?.secs_since_epoch ?? 0) - (a?.secs_since_epoch ?? 0);
	if (bySecs !== 0) return bySecs;
	return (b?.nanos_since_epoch ?? 0) - (a?.nanos_since_epoch ?? 0);
}

/**
 * The two timestamps on a library item move for different reasons: the app's
 * tracks real work (boards, events, templates), while the metadata's only moves
 * when the name, description or artwork changes. Sorting on either alone gets
 * "Recently updated" wrong — renaming an app would not surface it, and editing
 * a board would not either. The later of the two is what a user means by when
 * they last touched a project.
 */
export function lastTouched(item: LibraryItem): ISystemTime | undefined {
	return byTimestamp(item.app?.updated_at, item.updated_at) <= 0
		? item.app?.updated_at
		: item.updated_at;
}

function byRecency(a: LibraryItem, b: LibraryItem): number {
	const byTime = byTimestamp(lastTouched(a), lastTouched(b));
	if (byTime !== 0) return byTime;
	return byIdentity(a, b);
}

export function compareItems(
	a: LibraryItem,
	b: LibraryItem,
	mode: SortMode,
): number {
	return mode === "alpha" ? byIdentity(a, b) : byRecency(a, b);
}

/** Pairs an app record with its metadata into the shape the sorters expect. */
export function toLibraryItem(app: IApp, metadata: IMetadata): LibraryItem {
	return { ...metadata, id: app.id, app };
}

/** A remote `[app, metadata]` list without the entries that are not such a pair. */
export function appPairs<T extends readonly [IApp, IMetadata | undefined]>(
	value: readonly T[] | null | undefined,
): T[] {
	return asArray(value).filter(
		(pair) =>
			Array.isArray(pair) &&
			isRecord(pair[0]) &&
			typeof pair[0].id === "string",
	);
}

/**
 * Orders raw `[app, metadata]` pairs by recency, for surfaces that hand the
 * tuples straight to `AppCard` instead of building library items. Shares
 * {@link byRecency} so every "recently updated" list in the product agrees.
 */
export function sortAppPairsByRecency<
	T extends readonly [IApp, IMetadata | undefined],
>(pairs: readonly T[]): T[] {
	return [...pairs].sort(([appA, metaA], [appB, metaB]) =>
		byRecency(
			toLibraryItem(appA, metaA ?? ({} as IMetadata)),
			toLibraryItem(appB, metaB ?? ({} as IMetadata)),
		),
	);
}

export function sortItems(items: LibraryItem[], mode: SortMode): LibraryItem[] {
	return [...items].sort((a, b) => compareItems(a, b, mode));
}

/** Epoch milliseconds of {@link lastTouched}, or 0 when neither timestamp is set. */
export function lastTouchedMs(item: LibraryItem): number {
	return parseDateValue(lastTouched(item))?.getTime() ?? 0;
}

/**
 * Below this many apps the whole library fits in a glance, so a "jump back in"
 * row or an updates rail only repeats cards that sit a few rows further down.
 */
export const RECENT_SHELVES_MIN_APPS = 8;
export const JUMP_BACK_IN_LIMIT = 6;
export const RECENTLY_UPDATED_LIMIT = 6;
export const RECENTLY_UPDATED_WINDOW_MS = 30 * 24 * 60 * 60 * 1000;

/**
 * The apps this user opened last, most recent first. Pinned and favorite apps
 * are left out: they already sit at the top of the page.
 */
export function recentlyUsedItems(
	items: readonly LibraryItem[],
	uses: readonly { appId: string }[],
	excluded: ReadonlySet<string>,
	limit = JUMP_BACK_IN_LIMIT,
): LibraryItem[] {
	const byId = new Map(items.map((item) => [item.id, item]));
	const result: LibraryItem[] = [];
	for (const use of uses) {
		if (result.length >= limit) break;
		const item = byId.get(use.appId);
		if (item && !excluded.has(item.id)) result.push(item);
	}
	return result;
}

/** Apps touched within the window, newest first. */
export function recentlyUpdatedItems(
	items: readonly LibraryItem[],
	now: number,
	limit = RECENTLY_UPDATED_LIMIT,
	windowMs = RECENTLY_UPDATED_WINDOW_MS,
): LibraryItem[] {
	return sortItems(
		items.filter((item) => {
			const touched = lastTouchedMs(item);
			return touched > 0 && now - touched <= windowMs;
		}),
		"recent",
	).slice(0, limit);
}

/**
 * Orders a user-arranged shelf (pinned or favorites). The explicit rank wins;
 * everything the user has not dragged into place falls back to the library's
 * current sort mode so the shelf never disagrees with the grid below it.
 */
export function sortItemsByRank(
	items: LibraryItem[],
	rankOf: (id: string) => number | null | undefined,
	mode: SortMode,
): LibraryItem[] {
	return [...items].sort((a, b) => {
		const rankA = rankOf(a.id) ?? UNRANKED;
		const rankB = rankOf(b.id) ?? UNRANKED;
		if (rankA !== rankB) return rankA - rankB;
		return compareItems(a, b, mode);
	});
}
