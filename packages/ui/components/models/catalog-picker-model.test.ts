import { describe, expect, test } from "bun:test";
import type { ModelPrice } from "../../lib/bit/model-pricing";
import { type IBit, IBitTypes } from "../../lib/schema/bit/bit";
import {
	type CatalogEntry,
	catalogKind,
	passesCatalogFilters,
	sortCatalog,
	toggleCatalogFilter,
} from "./catalog-picker-model";

function entry(
	name: string,
	{
		type = IBitTypes.Llm,
		run = "hosted",
		price = { kind: "unlisted" },
		mine = false,
		context = 0,
		intelligence,
	}: Partial<Pick<CatalogEntry, "run" | "price" | "mine">> & {
		type?: IBitTypes;
		context?: number;
		intelligence?: number;
	} = {},
): CatalogEntry {
	const bit = {
		id: name,
		type,
		parameters: { context_length: context },
		model_evaluation:
			intelligence === undefined
				? null
				: {
						evaluations: {
							artificial_analysis_intelligence_index: intelligence,
							artificial_analysis_intelligence_index_version: "5.0.2",
							benchmark_status: "measured",
						},
					},
	} as unknown as IBit;
	return {
		bit,
		name,
		kind: catalogKind(bit),
		run,
		price: price as ModelPrice,
		mine,
		maker: "Maker",
	};
}

const tokens = (input: number, output: number): ModelPrice => ({
	kind: "tokens",
	input,
	output,
	request: 0,
	fromBenchmark: false,
});

test("catalogKind groups model types the way the picker's tabs do", () => {
	const kinds = [
		IBitTypes.Llm,
		IBitTypes.Vlm,
		IBitTypes.ImageGeneration,
		IBitTypes.VideoGeneration,
		IBitTypes.Tts,
		IBitTypes.Stt,
		IBitTypes.Embedding,
		IBitTypes.ImageEmbedding,
		IBitTypes.Forecasting,
		IBitTypes.SystemOne,
	].map((type) => catalogKind({ type } as IBit));
	expect(kinds).toEqual([
		"chat",
		"chat",
		"media",
		"media",
		"voice",
		"listening",
		"search",
		"search",
		"forecasts",
		"other",
	]);
});

describe("passesCatalogFilters", () => {
	const local = entry("local", {
		run: "local",
		price: { kind: "free", where: "device" },
	});
	const vision = entry("vision", {
		type: IBitTypes.Vlm,
		mine: true,
		context: 1_000_000,
	});

	test("every filter must hold", () => {
		const filters = new Set(["device", "free"] as const);
		expect(passesCatalogFilters(local, filters)).toBe(true);
		expect(passesCatalogFilters(vision, filters)).toBe(false);
	});

	test("chat filters check images and context length", () => {
		expect(passesCatalogFilters(vision, new Set(["images", "long"]))).toBe(
			true,
		);
		expect(passesCatalogFilters(local, new Set(["long"]))).toBe(false);
		expect(passesCatalogFilters(vision, new Set(["mine", "hosted"]))).toBe(
			true,
		);
	});
});

test("turning on one run filter turns off the other", () => {
	const hosted = toggleCatalogFilter(new Set(["hosted", "free"]), "device");
	expect([...hosted].sort()).toEqual(["device", "free"]);
	expect([...toggleCatalogFilter(hosted, "device")]).toEqual(["free"]);
});

describe("sortCatalog", () => {
	const rows = [
		entry("Bravo", { intelligence: 20, price: tokens(1, 4), context: 100 }),
		entry("Alpha", { price: tokens(0.1, 0.2), context: 500 }),
		entry("Charlie", { intelligence: 40, mine: true }),
		entry("Delta", { intelligence: 30 }),
	];
	const names = (sorted: CatalogEntry[]) => sorted.map((row) => row.name);

	test("suggested puts the profile's models first, then the best rated", () => {
		expect(names(sortCatalog(rows, "suggested"))).toEqual([
			"Charlie",
			"Delta",
			"Bravo",
			"Alpha",
		]);
	});

	test("price puts unlisted prices last", () => {
		expect(names(sortCatalog(rows, "price"))).toEqual([
			"Alpha",
			"Bravo",
			"Charlie",
			"Delta",
		]);
	});

	test("context puts the longest first", () => {
		expect(names(sortCatalog(rows, "context")).slice(0, 2)).toEqual([
			"Alpha",
			"Bravo",
		]);
	});
});
