import type { LucideIcon } from "lucide-react";
import type React from "react";
import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";
import type { IAppPointedAt } from "../lib/pointed-at";
import { type FrecencyEntry, recordUse } from "../lib/spotlight/frecency";
import type { SpotlightChip, SpotlightKind } from "../lib/spotlight/kinds";

export type { SpotlightChip, SpotlightKind } from "../lib/spotlight/kinds";

export type SpotlightItemType =
	| "navigation"
	| "project"
	| "action"
	| "dynamic"
	| "recent"
	| "shortcut"
	| "ai";

export interface SpotlightItemAction {
	id: string;
	label: string;
	icon?: LucideIcon;
	/** Also runs straight from the row: ⇧↵ or ⌥↵. */
	key?: "shift" | "alt";
	run: () => void | Promise<void>;
	keepOpen?: boolean;
	tone?: "danger";
}

export interface SpotlightMeta {
	label: string;
	value: string;
	tone?: "danger";
}

export interface SpotlightPromptAction {
	id: string;
	/** The row's text for what was typed, e.g. `Create offline app “Invoices”`. */
	label: (text: string) => string;
	description?: string;
	icon?: LucideIcon;
	/** Resolving to `false` keeps the palette open: the failure was already shown. */
	run: (text: string) => unknown;
}

interface SpotlightScopeBase {
	id: string;
	label: string;
	icon?: LucideIcon;
	iconUrl?: string;
	placeholder?: string;
	/** What a question asked inside the scope is about. */
	pointedAt?: IAppPointedAt;
}

export type SpotlightScope =
	| (SpotlightScopeBase & {
			type: "items";
			/** A function is read each time the list renders, for lists of what is registered. */
			items: SpotlightItem[] | (() => SpotlightItem[]);
	  })
	| (SpotlightScopeBase & { type: "app"; appId: string })
	| (SpotlightScopeBase & { type: "bot"; botKey: string })
	| (SpotlightScopeBase & { type: "board"; appId: string; boardId: string })
	| (SpotlightScopeBase & {
			type: "prompt";
			actions: SpotlightPromptAction[];
			hint?: string;
	  });

export interface SpotlightItem {
	id: string;
	type: SpotlightItemType;
	/** What it is, as its tag and filter chip show it; derived from `type` when unset. */
	kind?: SpotlightKind;
	label: string;
	/** Longer text for the preview pane. */
	description?: string;
	/** Where it lives, shown after the label: an app name, a board. */
	context?: string;
	icon?: LucideIcon | React.ReactNode;
	iconUrl?: string;
	/** Replaces the icon box, e.g. a bot's face. */
	avatar?: React.ReactNode;
	keywords?: string[];
	/** Display form of a chord, e.g. `⌘⇧E`. */
	shortcut?: string;
	group?: string;
	/** Resolving to `false` inside a prompt keeps the palette open. */
	action: () => unknown;
	disabled?: boolean;
	priority?: number;
	/** Found by search and listed inside the item; never shown at the top level while empty. */
	subItems?: SpotlightItem[];
	/** → looks inside: the item opens this instead of running its action. */
	scope?: SpotlightScope;
	/** More things to do with it: listed in the preview and under ⌘K. */
	actions?: SpotlightItemAction[];
	meta?: SpotlightMeta[];
	/** In-app route; lets the palette remember it, open it in a new window and copy a link. */
	href?: string;
	/** The verb for ↵, e.g. "Open", "Message". */
	openLabel?: string;
	/** Never listed while the field is empty. */
	searchOnly?: boolean;
	tone?: "danger";
	/** If true, the palette stays open after the action runs. */
	keepOpen?: boolean;
}

export interface SpotlightGroup {
	id: string;
	label: string;
	priority?: number;
	/** Commands of the page in front: listed first while the field is empty. */
	context?: boolean;
}

/** What "Send with …" attaches to a question asked from the palette. */
export interface SpotlightSurface {
	pointedAt: IAppPointedAt;
	appId?: string;
	boardId?: string;
	/** The more specific surface wins: a board over its app. */
	rank: number;
}

export interface SpotlightRecent {
	id: string;
	label: string;
	kind: SpotlightKind;
	context?: string;
	href?: string;
	iconUrl?: string;
	at: number;
}

export interface SpotlightOpenOptions {
	query?: string;
	chip?: SpotlightChip;
	scope?: SpotlightScope;
	/** Opens inside this item's scope as soon as it is registered. */
	itemId?: string;
}

interface SpotlightPersisted {
	recents: SpotlightRecent[];
	pinned: SpotlightRecent[];
	frecency: Record<string, FrecencyEntry>;
	/** The bot ⌘↵ asks: `general`, `flux` or a bot id. */
	askBot: string;
	/** Whether a question carries the surface in front. */
	attachSurface: boolean;
}

interface SpotlightState extends SpotlightPersisted {
	isOpen: boolean;
	query: string;
	chip: SpotlightChip;
	scopes: SpotlightScope[];
	pendingItemId: string | null;
	staticItems: SpotlightItem[];
	dynamicItems: Map<string, SpotlightItem[]>;
	groups: SpotlightGroup[];
	surfaces: Map<string, SpotlightSurface>;

	open: (options?: SpotlightOpenOptions) => void;
	close: () => void;
	toggle: () => void;
	setQuery: (query: string) => void;
	setChip: (chip: SpotlightChip) => void;
	pushScope: (scope: SpotlightScope) => void;
	popScope: () => void;
	clearPendingItem: () => void;

	registerStaticItems: (items: SpotlightItem[]) => void;
	unregisterStaticItems: (itemIds: string[]) => void;
	registerDynamicItems: (sourceId: string, items: SpotlightItem[]) => void;
	unregisterDynamicItems: (sourceId: string) => void;
	registerGroup: (group: SpotlightGroup) => void;
	unregisterGroup: (groupId: string) => void;
	registerSurface: (sourceId: string, surface: SpotlightSurface) => void;
	unregisterSurface: (sourceId: string) => void;

	recordItemUsage: (item: SpotlightItem | string) => void;
	removeRecent: (itemId: string) => void;
	clearRecentItems: () => void;
	togglePin: (item: SpotlightItem) => void;
	setAskBot: (botKey: string) => void;
	setAttachSurface: (attach: boolean) => void;

	getAllItems: () => SpotlightItem[];
}

/** Opens the palette inside "New app…", e.g. from the tray or an empty library. */
export const SPOTLIGHT_NEW_APP_ITEM = "action-new-app";

const MAX_RECENTS = 12;
const MAX_PINNED = 12;

const TYPE_KIND: Record<SpotlightItemType, SpotlightKind> = {
	navigation: "nav",
	project: "app",
	action: "command",
	dynamic: "command",
	recent: "command",
	shortcut: "app",
	ai: "ask",
};

export function itemKind(item: Pick<SpotlightItem, "kind" | "type">) {
	return item.kind ?? TYPE_KIND[item.type];
}

export function snapshotItem(item: SpotlightItem, at = Date.now()) {
	const snapshot: SpotlightRecent = {
		id: item.id,
		label: item.label,
		kind: itemKind(item),
		at,
	};
	if (item.context) snapshot.context = item.context;
	if (item.href) snapshot.href = item.href;
	if (item.iconUrl) snapshot.iconUrl = item.iconUrl;
	return snapshot;
}

/** The surface a question is asked about: the most specific one registered last. */
export function activeSurface(
	surfaces: ReadonlyMap<string, SpotlightSurface>,
): SpotlightSurface | null {
	let best: SpotlightSurface | null = null;
	for (const surface of surfaces.values())
		if (!best || surface.rank >= best.rank) best = surface;
	return best;
}

const CLOSED = {
	isOpen: false,
	query: "",
	chip: "all" as SpotlightChip,
	scopes: [] as SpotlightScope[],
	pendingItemId: null,
};

export const useSpotlightStore = create<SpotlightState>()(
	persist(
		(set, get) => ({
			...CLOSED,
			staticItems: [],
			dynamicItems: new Map(),
			groups: [],
			surfaces: new Map(),
			recents: [],
			pinned: [],
			frecency: {},
			askBot: "general",
			attachSurface: true,

			open: (options) =>
				set({
					isOpen: true,
					query: options?.query ?? "",
					chip: options?.chip ?? "all",
					scopes: options?.scope ? [options.scope] : [],
					pendingItemId: options?.itemId ?? null,
				}),
			close: () => set(CLOSED),
			toggle: () => {
				if (get().isOpen) set(CLOSED);
				else get().open();
			},
			setQuery: (query) => set({ query }),
			setChip: (chip) => set({ chip }),
			pushScope: (scope) =>
				set((state) => ({
					scopes: [...state.scopes, scope],
					query: "",
					chip: "all",
				})),
			popScope: () =>
				set((state) => ({ scopes: state.scopes.slice(0, -1), query: "" })),
			clearPendingItem: () => set({ pendingItemId: null }),

			registerStaticItems: (items) =>
				set((state) => {
					const incoming = new Map(items.map((item) => [item.id, item]));
					const kept = state.staticItems.map(
						(existing) => incoming.get(existing.id) ?? existing,
					);
					const known = new Set(state.staticItems.map((item) => item.id));
					return {
						staticItems: [
							...kept,
							...items.filter((item) => !known.has(item.id)),
						],
					};
				}),
			unregisterStaticItems: (itemIds) =>
				set((state) => {
					const drop = new Set(itemIds);
					return {
						staticItems: state.staticItems.filter((item) => !drop.has(item.id)),
					};
				}),
			registerDynamicItems: (sourceId, items) =>
				set((state) => {
					const next = new Map(state.dynamicItems);
					next.set(sourceId, items);
					return { dynamicItems: next };
				}),
			unregisterDynamicItems: (sourceId) =>
				set((state) => {
					if (!state.dynamicItems.has(sourceId)) return state;
					const next = new Map(state.dynamicItems);
					next.delete(sourceId);
					return { dynamicItems: next };
				}),
			registerGroup: (group) =>
				set((state) => ({
					groups: state.groups.some((entry) => entry.id === group.id)
						? state.groups.map((entry) =>
								entry.id === group.id ? group : entry,
							)
						: [...state.groups, group],
				})),
			unregisterGroup: (groupId) =>
				set((state) => ({
					groups: state.groups.filter((group) => group.id !== groupId),
				})),
			registerSurface: (sourceId, surface) =>
				set((state) => {
					const next = new Map(state.surfaces);
					next.delete(sourceId);
					next.set(sourceId, surface);
					return { surfaces: next };
				}),
			unregisterSurface: (sourceId) =>
				set((state) => {
					if (!state.surfaces.has(sourceId)) return state;
					const next = new Map(state.surfaces);
					next.delete(sourceId);
					return { surfaces: next };
				}),

			recordItemUsage: (item) =>
				set((state) => {
					const id = typeof item === "string" ? item : item.id;
					const now = Date.now();
					const frecency = recordUse(state.frecency, id, now);
					if (typeof item === "string") return { frecency };
					const kind = itemKind(item);
					if (kind === "ask" || kind === "option") return { frecency };
					return {
						frecency,
						recents: [
							snapshotItem(item, now),
							...state.recents.filter((recent) => recent.id !== id),
						].slice(0, MAX_RECENTS),
					};
				}),
			removeRecent: (itemId) =>
				set((state) => {
					const { [itemId]: _, ...frecency } = state.frecency;
					return {
						recents: state.recents.filter((recent) => recent.id !== itemId),
						frecency,
					};
				}),
			clearRecentItems: () => set({ recents: [], frecency: {} }),
			togglePin: (item) =>
				set((state) =>
					state.pinned.some((pin) => pin.id === item.id)
						? { pinned: state.pinned.filter((pin) => pin.id !== item.id) }
						: {
								pinned: [...state.pinned, snapshotItem(item)].slice(
									-MAX_PINNED,
								),
							},
				),
			setAskBot: (askBot) => set({ askBot }),
			setAttachSurface: (attachSurface) => set({ attachSurface }),

			getAllItems: () => {
				const state = get();
				return [
					...state.staticItems,
					...Array.from(state.dynamicItems.values()).flat(),
				];
			},
		}),
		{
			name: "spotlight-storage",
			version: 2,
			storage: createJSONStorage(() => localStorage),
			partialize: (state): SpotlightPersisted => ({
				recents: state.recents,
				pinned: state.pinned,
				frecency: state.frecency,
				askBot: state.askBot,
				attachSurface: state.attachSurface,
			}),
			migrate: (persisted, version) => {
				if (version >= 2) return persisted as SpotlightPersisted;
				const legacy = (persisted ?? {}) as {
					frecencyData?: Record<string, { count?: number; lastUsed?: number }>;
				};
				const frecency: Record<string, FrecencyEntry> = {};
				for (const [id, entry] of Object.entries(legacy.frecencyData ?? {}))
					if (entry?.count && entry.lastUsed)
						frecency[id] = { count: entry.count, lastUsed: entry.lastUsed };
				return {
					recents: [],
					pinned: [],
					frecency,
					askBot: "general",
					attachSurface: true,
				} satisfies SpotlightPersisted;
			},
		},
	),
);

export function useSpotlightOpen() {
	return useSpotlightStore((state) => state.isOpen);
}
