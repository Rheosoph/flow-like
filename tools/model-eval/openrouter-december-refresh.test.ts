import { describe, expect, test } from "bun:test";
import { CATALOG_PREVIEWS, planPreviewUpdates } from "./catalog-preview";
import { MUSE_VIDEO_PREVIEW } from "./catalog-preview-visual";
import {
	MUSE_VIDEO_DRAFT,
	OPENROUTER_REFRESH,
} from "./openrouter-december-refresh";

describe("December OpenRouter catalog", () => {
	test("keeps the existing Bit IDs and distinguishes pinned Jev from Latest", () => {
		const updates = OPENROUTER_REFRESH.filter((entry) => entry.previous);
		expect(
			Object.fromEntries(updates.map((entry) => [entry.id, entry.modelId])),
		).toEqual({
			f2fj3av0knzf0geg5cgpxxv1: "deepseek/deepseek-v4.1-flash-1214",
			g138so2gabbwdo2x2dly0mra: "google/gemini-helium",
			zxdnoj7kcwvf9jcg3llvafe0: "typesafe/jev-1.16",
			issfbd5vazd2lp8ip5po4lvu: "~typesafe/jev-latest",
		});
	});

	test("each card has a unique identity, artwork, a use case and a sourced estimate", () => {
		expect(OPENROUTER_REFRESH).toHaveLength(10);
		const entries = [...OPENROUTER_REFRESH, MUSE_VIDEO_DRAFT];
		for (const values of [
			entries.map((entry) => entry.id),
			entries.map((entry) => entry.modelId),
			entries.map((entry) => entry.bit.model_slug),
		])
			expect(new Set(values).size).toBe(entries.length);
		for (const { modelId, bit, meta, model } of entries) {
			expect(bit.parameters.provider).toMatchObject({
				provider_name: "hosted:openrouter",
				model_id: modelId,
			});
			expect(meta.icon).toStartWith("https://");
			expect(meta.thumbnail).toStartWith("https://");
			expect(meta.use_case.trim()).toBeTruthy();
			expect(meta.description.trim()).toBeTruthy();
			const key =
				bit.type === "Vlm" ? "intelligence_estimate" : "quality_estimate";
			const estimate = model.evaluations[key] as {
				score: number;
				sources: string[];
			};
			expect(estimate.score).toBeGreaterThan(0);
			expect(estimate.score).toBeLessThanOrEqual(100);
			expect(estimate.sources[0]).toStartWith("https://");
		}
	});

	test("live previews match their published IDs and video stays in the draft", () => {
		const rows = OPENROUTER_REFRESH.map(({ id, bit, meta }) => ({
			id,
			...bit,
			meta: { en: meta },
		}));
		expect(rows.some((row) => row.type === "VideoGeneration")).toBe(false);
		const previews = CATALOG_PREVIEWS.filter((entry) =>
			OPENROUTER_REFRESH.some((row) => row.modelId === entry.model_id),
		);
		const plans = planPreviewUpdates(rows, previews);
		expect(plans).toHaveLength(3);
		for (const plan of plans) expect(plan.changed).toBe(false);
		const { id, bit, meta } = MUSE_VIDEO_DRAFT;
		expect(bit.type).toBe("VideoGeneration");
		expect(
			planPreviewUpdates(
				[{ id, ...bit, meta: { en: meta } }],
				[MUSE_VIDEO_PREVIEW],
			)[0].changed,
		).toBe(false);
	});
});
