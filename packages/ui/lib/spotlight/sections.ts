import type {
	SpotlightGroup,
	SpotlightItem,
	SpotlightRecent,
} from "../../state/spotlight-state";
import { type FrecencyEntry, frecencyBoost } from "./frecency";
import { type SpotlightChip, type SpotlightKind, chipAccepts } from "./kinds";
import { isQuestion, rankItems } from "./rank";

export interface SpotlightSection {
	id: string;
	title: string;
	items: SpotlightItem[];
}

export interface SectionLabels {
	kind: (kind: SpotlightKind) => string;
	plural: (kind: SpotlightKind) => string;
	topHit: string;
	results: string;
	related: string;
	askABot: string;
	askTypeQuestion: string;
	nothingMatches: (query: string) => string;
	nothingIn: (scope: string, query: string) => string;
	pinned: string;
	recent: string;
	bots: string;
	places: string;
	chats: string;
}

export interface SectionInput {
	/** Every top-level item: registered ones and the palette's own sources. */
	items: readonly SpotlightItem[];
	groups: readonly SpotlightGroup[];
	query: string;
	chip: SpotlightChip;
	recents: readonly SpotlightRecent[];
	pinned: readonly SpotlightRecent[];
	frecency: Readonly<Record<string, FrecencyEntry>>;
	/** One row per bot that can be asked, the current bot first. */
	askRows: readonly SpotlightItem[];
	labels: SectionLabels;
	/** A remembered item whose source is not loaded right now. */
	fromSnapshot: (recent: SpotlightRecent) => SpotlightItem | null;
	kindOf: (item: SpotlightItem) => SpotlightKind;
	now?: number;
}

const MAX_RESULTS = 40;
const MAX_RELATED = 6;
const MAX_RECENT = 6;
const MAX_BOTS = 4;
const CONTEXT_BOOST = 8;
const RECENT_BOOST = 6;

function uniqueById(items: readonly SpotlightItem[]): SpotlightItem[] {
	const seen = new Set<string>();
	const out: SpotlightItem[] = [];
	for (const item of items) {
		if (seen.has(item.id)) continue;
		seen.add(item.id);
		out.push(item);
	}
	return out;
}

/** Sub-items are searchable from the top level, labelled with where they live. */
export function flattenSearchable(
	items: readonly SpotlightItem[],
): SpotlightItem[] {
	const out: SpotlightItem[] = [];
	for (const item of items) {
		out.push(item);
		for (const sub of item.subItems ?? [])
			out.push({
				...sub,
				group: sub.group ?? item.group,
				context: sub.context ?? item.label,
				searchOnly: true,
			});
	}
	return uniqueById(out);
}

export function groupByKind(
	items: readonly SpotlightItem[],
	kindOf: (item: SpotlightItem) => SpotlightKind,
	plural: (kind: SpotlightKind) => string,
	idPrefix = "kind",
): SpotlightSection[] {
	const byKind = new Map<SpotlightKind, SpotlightItem[]>();
	for (const item of items) {
		const kind = kindOf(item);
		const list = byKind.get(kind);
		if (list) list.push(item);
		else byKind.set(kind, [item]);
	}
	return Array.from(byKind, ([kind, list]) => ({
		id: `${idPrefix}:${kind}`,
		title: plural(kind),
		items: list,
	}));
}

function contextGroupIds(groups: readonly SpotlightGroup[]): Set<string> {
	return new Set(
		groups.filter((group) => group.context).map((group) => group.id),
	);
}

function emptySections(input: SectionInput): SpotlightSection[] {
	const { items, groups, labels, kindOf } = input;
	const byId = new Map(items.map((item) => [item.id, item]));
	const sections: SpotlightSection[] = [];
	const shown = new Set<string>();
	const take = (list: SpotlightItem[]) =>
		list.filter((item) => {
			if (shown.has(item.id)) return false;
			shown.add(item.id);
			return true;
		});

	const contextGroups = groups
		.filter((group) => group.context)
		.sort((a, b) => (b.priority ?? 0) - (a.priority ?? 0));
	for (const group of contextGroups) {
		const list = take(
			items.filter(
				(item) => item.group === group.id && !item.searchOnly && !item.disabled,
			),
		);
		if (list.length)
			sections.push({
				id: `group:${group.id}`,
				title: group.label,
				items: list,
			});
	}

	const resolve = (recent: SpotlightRecent) =>
		byId.get(recent.id) ?? input.fromSnapshot(recent);
	const pinned = take(
		input.pinned
			.map(resolve)
			.filter((item): item is SpotlightItem => Boolean(item)),
	);
	if (pinned.length)
		sections.push({ id: "pinned", title: labels.pinned, items: pinned });

	const recent = take(
		input.recents
			.map(resolve)
			.filter((item): item is SpotlightItem => Boolean(item)),
	).slice(0, MAX_RECENT);
	if (recent.length)
		sections.push({ id: "recent", title: labels.recent, items: recent });

	const bots = take(
		items.filter((item) => kindOf(item) === "bot" && !item.searchOnly),
	).slice(0, MAX_BOTS);
	if (bots.length)
		sections.push({ id: "bots", title: labels.bots, items: bots });

	const places = take(
		items.filter((item) => kindOf(item) === "nav" && !item.searchOnly),
	);
	if (places.length)
		sections.push({ id: "places", title: labels.places, items: places });
	return sections;
}

function askSections(input: SectionInput, searchable: SpotlightItem[]) {
	const { labels, query, askRows, kindOf } = input;
	const sections: SpotlightSection[] = [
		{
			id: "ask",
			title: query.trim() ? labels.askABot : labels.askTypeQuestion,
			items: [...askRows],
		},
	];
	const chats = searchable.filter((item) => kindOf(item) === "chat");
	const found = query.trim()
		? rankItems(chats, query, { loose: true })
		: chats.filter((item) => !item.searchOnly);
	if (found.length)
		sections.push({ id: "chats", title: labels.chats, items: found });
	return sections;
}

/** The palette's list for a field and chip, outside any scope. */
export function buildSections(input: SectionInput): SpotlightSection[] {
	const { query, chip, labels, kindOf } = input;
	const enabled = input.items.filter((item) => !item.disabled);
	const searchable = flattenSearchable(enabled);
	if (chip === "ask") return askSections(input, searchable);
	const pool = searchable.filter((item) => chipAccepts(chip, kindOf(item)));

	const trimmed = query.trim();
	if (!trimmed) {
		if (chip === "all") return emptySections({ ...input, items: enabled });
		return groupByKind(
			pool.filter((item) => !item.searchOnly),
			kindOf,
			labels.plural,
		);
	}

	const context = contextGroupIds(input.groups);
	const recent = new Set(input.recents.map((entry) => entry.id));
	const now = input.now ?? Date.now();
	const boost = (item: SpotlightItem) =>
		frecencyBoost(input.frecency[item.id], now) +
		(item.group && context.has(item.group) ? CONTEXT_BOOST : 0) +
		(recent.has(item.id) ? RECENT_BOOST : 0);
	const ask = input.askRows[0];

	if (isQuestion(trimmed)) {
		const related = rankItems(pool, trimmed, { loose: true, boost });
		const sections: SpotlightSection[] = [];
		if (ask) sections.push({ id: "top", title: labels.topHit, items: [ask] });
		if (related.length)
			sections.push({
				id: "related",
				title: labels.related,
				items: related.slice(0, MAX_RELATED),
			});
		return sections;
	}

	const ranked = rankItems(pool, trimmed, { boost });
	if (!ranked.length)
		return ask
			? [{ id: "none", title: labels.nothingMatches(trimmed), items: [ask] }]
			: [];
	const sections: SpotlightSection[] = [
		{ id: "top", title: labels.topHit, items: [ranked[0]] },
	];
	if (ranked.length > 1)
		sections.push({
			id: "results",
			title: labels.results,
			items: ranked.slice(1, MAX_RESULTS),
		});
	if (ask) sections.push({ id: "ask", title: labels.askABot, items: [ask] });
	return sections;
}

/** The list inside a scope that lists things (an app, a bot, a picker). */
export function buildScopeSections(input: {
	items: readonly SpotlightItem[];
	query: string;
	scopeLabel: string;
	ask: SpotlightItem | null;
	labels: SectionLabels;
	kindOf: (item: SpotlightItem) => SpotlightKind;
	sectionOf?: (item: SpotlightItem) => string | undefined;
}): SpotlightSection[] {
	const { items, query, labels, kindOf, ask } = input;
	const trimmed = query.trim();
	const enabled = items.filter((item) => !item.disabled);
	if (!trimmed) {
		const visible = enabled.filter((item) => !item.searchOnly);
		if (!input.sectionOf) return groupByKind(visible, kindOf, labels.plural);
		const sections = new Map<string, SpotlightItem[]>();
		for (const item of visible) {
			const title = input.sectionOf(item) ?? labels.plural(kindOf(item));
			const list = sections.get(title);
			if (list) list.push(item);
			else sections.set(title, [item]);
		}
		return Array.from(sections, ([title, list]) => ({
			id: `section:${title}`,
			title,
			items: list,
		}));
	}
	const ranked = rankItems(flattenSearchable(enabled), trimmed);
	const sections: SpotlightSection[] = [];
	if (ranked.length)
		sections.push({ id: "results", title: labels.results, items: ranked });
	if (ask)
		sections.push({
			id: "ask",
			title: ranked.length
				? labels.askABot
				: labels.nothingIn(input.scopeLabel, trimmed),
			items: [ask],
		});
	return sections;
}
