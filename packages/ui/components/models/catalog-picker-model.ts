import { type ModelPrice, priceValue } from "../../lib/bit/model-pricing";
import { bitRating } from "../../lib/bit/model-rating";
import { type IBit, IBitTypes } from "../../lib/schema/bit/bit";
import type { RunFilter } from "../settings/model-catalog/use-model-catalog";

/** What a model is for, as the catalog picker's tabs group them. */
export type CatalogKind =
	| "chat"
	| "media"
	| "voice"
	| "listening"
	| "search"
	| "forecasts"
	| "other";

export const CATALOG_KINDS: readonly CatalogKind[] = [
	"chat",
	"media",
	"voice",
	"listening",
	"search",
	"forecasts",
	"other",
];

export type CatalogFilter =
	| "mine"
	| "device"
	| "hosted"
	| "free"
	| "images"
	| "long";

/** Filters that only mean something for chat models. */
export const CHAT_ONLY_FILTERS: ReadonlySet<CatalogFilter> = new Set([
	"images",
	"long",
]);

export type CatalogSort = "suggested" | "name" | "rating" | "price" | "context";

/** Enough context for a long report or a contract in one go. */
export const LONG_CONTEXT_TOKENS = 200_000;

export function catalogKind(bit: IBit): CatalogKind {
	switch (bit.type) {
		case IBitTypes.Llm:
		case IBitTypes.Vlm:
			return "chat";
		case IBitTypes.ImageGeneration:
		case IBitTypes.VideoGeneration:
			return "media";
		case IBitTypes.Tts:
			return "voice";
		case IBitTypes.Stt:
			return "listening";
		case IBitTypes.Embedding:
		case IBitTypes.ImageEmbedding:
			return "search";
		case IBitTypes.Forecasting:
			return "forecasts";
		default:
			return "other";
	}
}

export function contextTokens(bit: IBit): number {
	const length = (bit.parameters as { context_length?: unknown } | undefined)
		?.context_length;
	return typeof length === "number" && Number.isFinite(length) ? length : 0;
}

export interface CatalogEntry {
	bit: IBit;
	name: string;
	kind: CatalogKind;
	run: RunFilter;
	price: ModelPrice;
	mine: boolean;
	maker: string;
}

/** Opposite run filters exclude each other, so turning one on turns the other off. */
export function toggleCatalogFilter(
	filters: ReadonlySet<CatalogFilter>,
	filter: CatalogFilter,
): Set<CatalogFilter> {
	const next = new Set(filters);
	if (next.has(filter)) {
		next.delete(filter);
		return next;
	}
	next.add(filter);
	if (filter === "device") next.delete("hosted");
	if (filter === "hosted") next.delete("device");
	return next;
}

export function passesCatalogFilters(
	entry: CatalogEntry,
	filters: ReadonlySet<CatalogFilter>,
): boolean {
	for (const filter of filters) {
		switch (filter) {
			case "mine":
				if (!entry.mine) return false;
				break;
			case "device":
				if (entry.run !== "local") return false;
				break;
			case "hosted":
				if (entry.run !== "hosted") return false;
				break;
			case "free":
				if (entry.price.kind !== "free") return false;
				break;
			case "images":
				if (entry.bit.type !== IBitTypes.Vlm) return false;
				break;
			case "long":
				if (contextTokens(entry.bit) < LONG_CONTEXT_TOKENS) return false;
				break;
		}
	}
	return true;
}

function score(entry: CatalogEntry): number {
	return bitRating(entry.bit)?.score ?? -1;
}

function priceOrder(entry: CatalogEntry): number {
	return priceValue(entry.price) ?? Number.POSITIVE_INFINITY;
}

const COMPARE: Record<
	CatalogSort,
	(a: CatalogEntry, b: CatalogEntry) => number
> = {
	suggested: (a, b) =>
		Number(b.mine) - Number(a.mine) ||
		score(b) - score(a) ||
		a.name.localeCompare(b.name),
	name: (a, b) => a.name.localeCompare(b.name),
	rating: (a, b) => score(b) - score(a) || a.name.localeCompare(b.name),
	price: (a, b) => {
		const order = priceOrder(a) - priceOrder(b);
		return Number.isNaN(order) || order === 0
			? a.name.localeCompare(b.name)
			: order;
	},
	context: (a, b) =>
		contextTokens(b.bit) - contextTokens(a.bit) || a.name.localeCompare(b.name),
};

export function sortCatalog(
	entries: readonly CatalogEntry[],
	sort: CatalogSort,
): CatalogEntry[] {
	return [...entries].sort(COMPARE[sort]);
}
