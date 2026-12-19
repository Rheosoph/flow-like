import { describe, expect, test } from "bun:test";
import { type IBit, IBitTypes } from "../../lib/schema/bit/bit";
import {
	type ChatModelModeModels,
	deriveChatModelModes,
	parseChatModelModeId,
	resolveChatModelChoice,
} from "./chat-model-modes";

interface Fixture {
	id: string;
	provider?: string;
	intelligence?: number;
	speed?: number;
	/** USD per million tokens, in and out. */
	price?: [number, number];
}

function bit({ id, provider = "hosted", intelligence, speed, price }: Fixture) {
	return {
		id,
		hub: "hub",
		type: IBitTypes.Llm,
		meta: { en: { name: id } },
		parameters: {
			provider: { provider_name: provider },
			...(price && {
				pricing: {
					input_micro_usd_per_million_tokens: price[0] * 1_000_000,
					output_micro_usd_per_million_tokens: price[1] * 1_000_000,
				},
			}),
		},
		model_evaluation: {
			median_output_tokens_per_second: speed ?? null,
			evaluations:
				intelligence === undefined
					? null
					: {
							artificial_analysis_intelligence_index: intelligence,
							artificial_analysis_intelligence_index_version: "5.0.2",
							benchmark_status: "measured",
						},
		},
	} as unknown as IBit;
}

const ids = (models: ChatModelModeModels) => ({
	auto: models.auto?.id ?? null,
	fast: models.fast?.id ?? null,
	thorough: models.thorough?.id ?? null,
	device: models.device?.id ?? null,
});

describe("deriveChatModelModes", () => {
	test("picks Thorough by rating, Fast by speed and the device model by rating", () => {
		const models = [
			bit({ id: "default", intelligence: 20, speed: 60, price: [1, 4] }),
			bit({ id: "deep", intelligence: 45, speed: 40, price: [3, 15] }),
			bit({ id: "quick", intelligence: 15, speed: 220, price: [0.1, 0.4] }),
			bit({ id: "weak-but-fast", intelligence: 4, speed: 400 }),
			bit({ id: "small-local", provider: "local", intelligence: 12 }),
			bit({ id: "big-local", provider: "mlx", intelligence: 22 }),
		];
		expect(ids(deriveChatModelModes(models))).toEqual({
			auto: "default",
			fast: "quick",
			thorough: "deep",
			device: "big-local",
		});
	});

	test("Fast falls back to the lowest price when no speed is measured", () => {
		const models = [
			bit({ id: "deep", intelligence: 40, price: [3, 15] }),
			bit({ id: "mid", intelligence: 25, price: [1, 4] }),
			bit({ id: "cheap", intelligence: 18, price: [0.1, 0.4] }),
		];
		const modes = deriveChatModelModes(models);
		expect(modes.thorough?.id).toBe("deep");
		expect(modes.fast?.id).toBe("cheap");
	});

	test("never gives Fast and Thorough the same model", () => {
		const modes = deriveChatModelModes([
			bit({ id: "only", intelligence: 30, speed: 90 }),
		]);
		expect(modes.thorough?.id).toBe("only");
		expect(modes.fast).toBeNull();
	});

	test("leaves out modes it has no figures for", () => {
		const modes = deriveChatModelModes([
			bit({ id: "a" }),
			bit({ id: "b", provider: "custom:openai" }),
		]);
		expect(ids(modes)).toEqual({
			auto: "a",
			fast: null,
			thorough: null,
			device: null,
		});
	});

	test("takes the first local model when no local model is rated", () => {
		const modes = deriveChatModelModes([
			bit({ id: "hosted", intelligence: 30 }),
			bit({ id: "local-a", provider: "local" }),
			bit({ id: "local-b", provider: "local" }),
		]);
		expect(modes.device?.id).toBe("local-a");
		expect(modes.thorough?.id).toBe("hosted");
	});

	test("only local models leave Fast and Thorough empty", () => {
		const modes = deriveChatModelModes([
			bit({ id: "local", provider: "local", intelligence: 20, speed: 50 }),
		]);
		expect(ids(modes)).toEqual({
			auto: "local",
			fast: null,
			thorough: null,
			device: "local",
		});
	});

	test("an empty profile has no modes", () => {
		expect(ids(deriveChatModelModes([]))).toEqual({
			auto: null,
			fast: null,
			thorough: null,
			device: null,
		});
	});
});

describe("resolveChatModelChoice", () => {
	const models = deriveChatModelModes([
		bit({ id: "deep", intelligence: 40, speed: 30 }),
		bit({ id: "quick", intelligence: 20, speed: 200 }),
		bit({ id: "other", intelligence: 10 }),
		bit({ id: "local", provider: "local", intelligence: 15 }),
	]);
	const base = {
		usesProfileModels: true,
		overridden: true,
		pickedMode: null,
		models,
	};

	test("no override is Auto, whatever model the selection fell back to", () => {
		expect(
			resolveChatModelChoice({
				...base,
				overridden: false,
				selectedModelId: "quick",
			}),
		).toEqual({ kind: "mode", mode: "auto" });
	});

	test("a selected mode model reads as its mode", () => {
		expect(
			resolveChatModelChoice({ ...base, selectedModelId: "quick" }),
		).toEqual({ kind: "mode", mode: "fast" });
		expect(
			resolveChatModelChoice({ ...base, selectedModelId: "local" }),
		).toEqual({ kind: "mode", mode: "device" });
	});

	test("any other model reads as that model", () => {
		expect(
			resolveChatModelChoice({ ...base, selectedModelId: "other" }),
		).toEqual({ kind: "model", modelId: "other" });
	});

	test("the picked mode wins while it still names the selected model", () => {
		const shared = { ...models, device: models.thorough };
		expect(
			resolveChatModelChoice({
				...base,
				models: shared,
				pickedMode: "device",
				selectedModelId: "deep",
			}),
		).toEqual({ kind: "mode", mode: "device" });
		expect(
			resolveChatModelChoice({
				...base,
				pickedMode: "fast",
				selectedModelId: "deep",
			}),
		).toEqual({ kind: "mode", mode: "thorough" });
	});

	test("an agent account's model is never a mode", () => {
		expect(
			resolveChatModelChoice({
				...base,
				usesProfileModels: false,
				selectedModelId: "quick",
			}),
		).toEqual({ kind: "model", modelId: "quick" });
	});
});

test("parseChatModelModeId accepts only known modes", () => {
	expect(parseChatModelModeId("fast")).toBe("fast");
	expect(parseChatModelModeId("turbo")).toBeNull();
	expect(parseChatModelModeId(null)).toBeNull();
});
