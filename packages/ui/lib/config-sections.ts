import type { INavigationItemState } from "./config-nav";
import { CONFIG_ROUTES } from "./config-nav";

/** Sections a person can pin to the bar; the desktop bar shows all of them. */
export const MAX_PINS = 6;
/** The phone's tab bar holds this many pins next to its "All" button. */
export const PHONE_BAR_SLOTS = 4;
/** A habit needs this many repeats before it is worth suggesting. */
export const MIN_HABIT_COUNT = 3;
export const MAX_SUGGESTIONS = 3;

export const SETTINGS_HREF: string = CONFIG_ROUTES.settings;

const FLOWS_HREF = "/library/config/flows";
const EVENTS_HREF = "/library/config/pages";
const DATA_STUDIO_HREF = "/library/config/explore";
const STORAGE_HREF = "/library/config/storage";
const DEVICES_HREF = "/library/config/devices";
const TEAM_HREF = "/library/config/team";
const MONETIZATION_HREF = "/library/config/sales";

export type SectionTone = "critical" | "warning" | "info";

/** The part of a dashboard "needs you" signal the section chrome reads. */
export interface SectionSignal {
	id: string;
	tone: SectionTone;
	label: string;
	subject?: string;
	/** Config route of the section the signal belongs to. */
	section?: string;
}

export interface SectionBadge {
	count: number;
	tone: Exclude<SectionTone, "info">;
}

export interface SectionHabit {
	to: string;
	count: number;
}

export type SectionSuggestion =
	| {
			kind: "attention";
			item: INavigationItemState;
			signal: SectionSignal;
			/** Further signals for the same section, beyond `signal`. */
			more: number;
	  }
	| { kind: "habit"; item: INavigationItemState; after: INavigationItemState };

export interface SectionAnchor {
	section: string;
	hash: string;
	label: string;
}

export interface SectionSearchHit {
	item: INavigationItemState;
	/** Set when the hit is a part of the section rather than the section itself. */
	anchor?: SectionAnchor;
}

function openHrefs(items: readonly INavigationItemState[]): Set<string> {
	return new Set(items.filter((item) => !item.lock).map((item) => item.href));
}

/**
 * Starting pins for someone who never pinned anything on this app: what a
 * builder opens most, or what a member who only uses the app needs. A store
 * app's owner also gets Monetization. Gaps are filled with the first open
 * sections, so the bar never starts with only the dashboard.
 */
export function defaultPins(
	items: readonly INavigationItemState[],
	options: Readonly<{ developerMode: boolean; sellsInStore: boolean }>,
): string[] {
	const wanted = options.developerMode
		? [CONFIG_ROUTES.dashboard, FLOWS_HREF, EVENTS_HREF, DATA_STUDIO_HREF]
		: [CONFIG_ROUTES.dashboard, STORAGE_HREF, DEVICES_HREF, TEAM_HREF];
	if (options.sellsInStore) wanted.push(MONETIZATION_HREF);
	const open = openHrefs(items);
	const pins = wanted.filter((href) => open.has(href));
	for (const item of items) {
		if (pins.length >= PHONE_BAR_SLOTS) break;
		if (item.lock || item.href === SETTINGS_HREF) continue;
		if (!pins.includes(item.href)) pins.push(item.href);
	}
	return pins.slice(0, MAX_PINS);
}

/** Stored pins narrowed to sections this app still lists, or the defaults when none are stored. */
export function resolvePins(
	stored: readonly string[] | undefined,
	items: readonly INavigationItemState[],
	defaults: readonly string[],
): string[] {
	const listed = new Set(items.map((item) => item.href));
	const pins = (stored ?? defaults).filter(
		(href, index, all) => listed.has(href) && all.indexOf(href) === index,
	);
	return pins.slice(0, MAX_PINS);
}

export function canPinMore(pins: readonly string[]): boolean {
	return pins.length < MAX_PINS;
}

export function pinSection(pins: readonly string[], href: string): string[] {
	if (pins.includes(href) || !canPinMore(pins)) return [...pins];
	return [...pins, href];
}

/** Never leaves the bar empty: the last pin stays. */
export function unpinSection(pins: readonly string[], href: string): string[] {
	const next = pins.filter((pin) => pin !== href);
	return next.length > 0 ? next : [...pins];
}

/**
 * Puts a section into the phone bar's last slot. The pin that held it moves to
 * fifth place, still pinned; with every pin taken, the last one gives way.
 */
export function moveIntoPhoneBar(
	pins: readonly string[],
	href: string,
): string[] {
	const rest = pins.filter((pin) => pin !== href);
	const at = Math.min(PHONE_BAR_SLOTS - 1, rest.length);
	return [...rest.slice(0, at), href, ...rest.slice(at)].slice(0, MAX_PINS);
}

/** The desktop bar keeps Settings on its right, so it is never one of the tabs. */
export function desktopTabs(pins: readonly string[]): string[] {
	return pins.filter((href) => href !== SETTINGS_HREF);
}

export function phoneTabs(pins: readonly string[]): string[] {
	return pins.slice(0, PHONE_BAR_SLOTS);
}

/** The pin the phone bar would give up for a new section, when it is full. */
export function phoneBarDisplaced(pins: readonly string[]): string | undefined {
	return pins.length >= PHONE_BAR_SLOTS ? pins[PHONE_BAR_SLOTS - 1] : undefined;
}

/** Counts of what needs you per section. Info signals inform suggestions, never a badge. */
export function sectionBadges(
	signals: readonly SectionSignal[],
): Map<string, SectionBadge> {
	const badges = new Map<string, SectionBadge>();
	for (const signal of signals) {
		if (!signal.section || signal.tone === "info") continue;
		const current = badges.get(signal.section);
		badges.set(signal.section, {
			count: (current?.count ?? 0) + 1,
			tone:
				current?.tone === "critical" || signal.tone === "critical"
					? "critical"
					: "warning",
		});
	}
	return badges;
}

/**
 * At most three places worth going next, each with its reason: first what
 * needs you, in the dashboard's order, then the section this person usually
 * opens after the current one. A section the bar already shows with a count is
 * left out, as are the current section and sections someone else would have
 * to unlock.
 */
export function buildSuggestions({
	items,
	activeHref,
	signals,
	shownInBar,
	badges,
	habits,
	limit = MAX_SUGGESTIONS,
}: Readonly<{
	items: readonly INavigationItemState[];
	activeHref?: string;
	signals: readonly SectionSignal[];
	shownInBar: ReadonlySet<string>;
	badges: ReadonlyMap<string, SectionBadge>;
	habits: readonly SectionHabit[];
	limit?: number;
}>): SectionSuggestion[] {
	const byHref = new Map(items.map((item) => [item.href, item]));
	const reachable = (href: string) => {
		const item = byHref.get(href);
		return item && item.lock?.kind !== "permission" ? item : undefined;
	};
	const taken = new Set<string>(activeHref ? [activeHref] : []);
	const suggestions: SectionSuggestion[] = [];

	for (const signal of signals) {
		const href = signal.section;
		if (!href || taken.has(href)) continue;
		if (shownInBar.has(href) && badges.has(href)) continue;
		const item = reachable(href);
		if (!item) continue;
		taken.add(href);
		const more = signals.filter((other) => other.section === href).length - 1;
		suggestions.push({ kind: "attention", item, signal, more });
	}

	const after = activeHref ? byHref.get(activeHref) : undefined;
	if (after) {
		const ranked = [...habits].sort((a, b) => b.count - a.count);
		for (const habit of ranked) {
			if (habit.count < MIN_HABIT_COUNT) break;
			if (taken.has(habit.to) || shownInBar.has(habit.to)) continue;
			const item = reachable(habit.to);
			if (!item || item.lock) continue;
			taken.add(habit.to);
			suggestions.push({ kind: "habit", item, after });
		}
	}

	return suggestions.slice(0, limit);
}

/** Sections visited lately, newest first, without the current one or what the bar shows. */
export function recentSections(
	recent: readonly string[],
	items: readonly INavigationItemState[],
	activeHref: string | undefined,
	shownInBar: ReadonlySet<string>,
	limit = 5,
): INavigationItemState[] {
	const byHref = new Map(items.map((item) => [item.href, item]));
	return recent
		.filter((href) => href !== activeHref && !shownInBar.has(href))
		.map((href) => byHref.get(href))
		.filter((item): item is INavigationItemState => !!item)
		.slice(0, limit);
}

/** Sections and the settings inside them that match the query, sections first. */
export function searchSections(
	items: readonly INavigationItemState[],
	anchors: readonly SectionAnchor[],
	query: string,
	limit = 12,
): SectionSearchHit[] {
	const needle = query.trim().toLowerCase();
	if (!needle) return [];
	const matches = (text: string) => text.toLowerCase().includes(needle);
	const byHref = new Map(items.map((item) => [item.href, item]));
	const sections: SectionSearchHit[] = items
		.filter(
			(item) =>
				matches(item.label) || matches(item.group) || matches(item.description),
		)
		.map((item) => ({ item }));
	const parts: SectionSearchHit[] = [];
	for (const anchor of anchors) {
		const item = byHref.get(anchor.section);
		if (item && matches(anchor.label)) parts.push({ item, anchor });
	}
	return [...sections, ...parts].slice(0, limit);
}

/** Groups in nav order, each with its sections. */
export function groupSections(
	items: readonly INavigationItemState[],
): { group: string; items: INavigationItemState[] }[] {
	const groups: { group: string; items: INavigationItemState[] }[] = [];
	for (const item of items) {
		const last = groups.at(-1);
		if (last && last.group === item.group) last.items.push(item);
		else groups.push({ group: item.group, items: [item] });
	}
	return groups;
}
