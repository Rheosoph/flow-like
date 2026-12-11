import { describe, expect, test } from "bun:test";
import { type IBit, IBitTypes } from "../schema/bit/bit";
import { bitRating, compareRating, ratingTier } from "./model-rating";

const estimate = {
	score: 23,
	low: 18,
	high: 28,
	confidence: "low",
	reasoning: "Estimated from the model card and comparable models.",
	sources: ["https://huggingface.co/example/model"],
	updated_at: "2026-10-27",
	version: "5.0.1",
	method: "paired-version-calibration",
};

const currentVersion = {
	artificial_analysis_intelligence_index_version: "5.0.1",
	benchmark_status: "measured",
};

function bit(type: IBitTypes, evaluations: Record<string, unknown>): IBit {
	return {
		id: `${type}-model`,
		type,
		model_evaluation: {
			slug: "model",
			name: "Model",
			creator_name: "Lab",
			creator_slug: "lab",
			evaluations,
		},
	} as unknown as IBit;
}

describe("model rating", () => {
	test("retains measured benchmark provenance without accepting unsafe source links", () => {
		const evaluations = {
			...currentVersion,
			artificial_analysis_intelligence_index: 51,
			benchmark_source_url: "https://artificialanalysis.ai/models/example",
			benchmark_verified_at: "2026-12-06",
			benchmark_notes:
				"Published Max-effort benchmark; deployment defaults were not measured.",
		};
		expect(bitRating(bit(IBitTypes.Llm, evaluations))).toMatchObject({
			score: 51,
			estimated: false,
			sources: [evaluations.benchmark_source_url],
			updatedAt: evaluations.benchmark_verified_at,
			reasoning: evaluations.benchmark_notes,
		});
		for (const source of [
			"javascript:alert(1)",
			"http://example.test",
			"https://user:password@example.test",
			"invalid",
		]) {
			expect(
				bitRating(
					bit(IBitTypes.Llm, {
						...evaluations,
						benchmark_source_url: source,
						benchmark_verified_at: "invalid",
					}),
				),
			).toMatchObject({ score: 51, sources: [], updatedAt: undefined });
		}
	});

	test("tiers each scale by its own floors", () => {
		expect(
			[30, 29.9, 18, 10, 9.9].map((s) => ratingTier("intelligence", s)),
		).toEqual([1, 2, 2, 3, 4]);
		expect([80, 79, 65, 50, 49].map((s) => ratingTier("quality", s))).toEqual([
			1, 2, 2, 3, 4,
		]);
	});

	test("rates chat models by the measured index before any estimate, including zero", () => {
		for (const score of [0, 51]) {
			const rating = bitRating(
				bit(IBitTypes.Llm, {
					...currentVersion,
					artificial_analysis_intelligence_index: score,
					intelligence_estimate: estimate,
				}),
			);
			expect(rating).toMatchObject({
				kind: "intelligence",
				score,
				estimated: false,
			});
		}
	});

	test("falls back to a valid intelligence estimate with its range", () => {
		const rating = bitRating(
			bit(IBitTypes.Vlm, {
				...currentVersion,
				benchmark_status: "estimated",
				intelligence_estimate: estimate,
			}),
		);
		expect(rating).toMatchObject({
			kind: "intelligence",
			score: 23,
			estimated: true,
			tier: 2,
			low: 18,
			high: 28,
			confidence: "low",
		});
		expect(
			bitRating(
				bit(IBitTypes.Llm, {
					...currentVersion,
					benchmark_status: "estimated",
					intelligence_estimate: { ...estimate, low: 30 },
				}),
			),
		).toBeNull();
	});

	test("does not rank old versions or unversioned estimates on the current scale", () => {
		for (const version of [undefined, "4.0", "5.0", "5.0.0", "5.0.3", "6.0"]) {
			expect(
				bitRating(
					bit(IBitTypes.Llm, {
						...currentVersion,
						artificial_analysis_intelligence_index_version: version,
						artificial_analysis_intelligence_index: 55.1,
						intelligence_estimate: estimate,
					}),
				),
			).toBeNull();
		}
		for (const invalidEstimate of [
			{ ...estimate, version: undefined },
			{ ...estimate, version: "4.0" },
			{ ...estimate, version: "5.0.2" },
			{ ...estimate, method: undefined },
			{ ...estimate, method: "unrecognized-estimate" },
		]) {
			expect(
				bitRating(
					bit(IBitTypes.Llm, {
						...currentVersion,
						benchmark_status: "estimated",
						intelligence_estimate: invalidEstimate,
					}),
				),
			).toBeNull();
		}
	});

	test("retains the exact supported version for measured scores and family estimates", () => {
		for (const version of ["5.0.1", "5.0.2"]) {
			const evaluations = {
				artificial_analysis_intelligence_index_version: version,
				benchmark_status: "measured",
				artificial_analysis_intelligence_index: 38.02,
			};
			expect(bitRating(bit(IBitTypes.Llm, evaluations))).toMatchObject({
				version,
				score: 38.02,
				estimated: false,
			});
			expect(
				bitRating(
					bit(IBitTypes.Llm, {
						...evaluations,
						benchmark_status: "estimated",
						intelligence_estimate: {
							...estimate,
							version,
							method: "model-family-estimate",
						},
					}),
				),
			).toMatchObject({ version, score: estimate.score, estimated: true });
		}
	});

	test("shows family estimates with their evidence and uncertainty", () => {
		const familyEstimate = {
			...estimate,
			method: "model-family-estimate",
			reasoning: "Uses the previous model in the same family as a guide.",
		};
		const evaluations = {
			...currentVersion,
			benchmark_status: "estimated",
			intelligence_estimate: familyEstimate,
		};
		expect(bitRating(bit(IBitTypes.Llm, evaluations))).toMatchObject({
			kind: "intelligence",
			score: familyEstimate.score,
			estimated: true,
			low: familyEstimate.low,
			high: familyEstimate.high,
			confidence: familyEstimate.confidence,
			reasoning: familyEstimate.reasoning,
			sources: familyEstimate.sources,
			updatedAt: familyEstimate.updated_at,
		});
		for (const invalid of [
			{ ...familyEstimate, version: "4.0" },
			{ ...familyEstimate, reasoning: "" },
			{ ...familyEstimate, high: familyEstimate.score - 1 },
		]) {
			expect(
				bitRating(
					bit(IBitTypes.Llm, {
						...evaluations,
						intelligence_estimate: invalid,
					}),
				),
			).toBeNull();
		}
	});

	test("rates every other type by its own category quality estimate only", () => {
		const quality = {
			...estimate,
			category: IBitTypes.Tts,
			criteria: "Naturalness and pronunciation.",
			score: 84,
			low: 78,
			high: 89,
		};
		expect(
			bitRating(bit(IBitTypes.Tts, { quality_estimate: quality })),
		).toMatchObject({
			kind: "quality",
			score: 84,
			tier: 1,
			criteria: quality.criteria,
		});
		expect(
			bitRating(bit(IBitTypes.Stt, { quality_estimate: quality })),
		).toBeNull();
		expect(
			bitRating(
				bit(IBitTypes.Tts, { artificial_analysis_intelligence_index: 50 }),
			),
		).toBeNull();
	});

	test("sorts rated models first, highest score first", () => {
		const models = [
			bit(IBitTypes.Llm, {}),
			bit(IBitTypes.Llm, {
				...currentVersion,
				artificial_analysis_intelligence_index: 20,
			}),
			bit(IBitTypes.Llm, {
				...currentVersion,
				artificial_analysis_intelligence_index: 40,
			}),
		];
		const scores = [...models]
			.sort(compareRating)
			.map((model) => bitRating(model)?.score ?? null);
		expect(scores).toEqual([40, 20, null]);
	});

	test("groups separate quality categories while comparing chat and vision on the same index", () => {
		const qualityBit = (type: IBitTypes, score: number) =>
			bit(type, {
				quality_estimate: {
					...estimate,
					category: type,
					criteria: "Quality within this task category.",
					score,
					low: score,
					high: score,
				},
			});
		const models = [
			qualityBit(IBitTypes.Tts, 95),
			bit(IBitTypes.Llm, {}),
			qualityBit(IBitTypes.Stt, 10),
			bit(IBitTypes.Llm, {
				...currentVersion,
				artificial_analysis_intelligence_index: 0,
			}),
			qualityBit(IBitTypes.Tts, 0),
			bit(IBitTypes.Tts, {}),
			bit(IBitTypes.Vlm, {
				...currentVersion,
				artificial_analysis_intelligence_index: 40,
			}),
			qualityBit(IBitTypes.Stt, 20),
		];
		expect(
			models
				.sort(compareRating)
				.map((model) => [model.type, bitRating(model)?.score ?? null]),
		).toEqual([
			[IBitTypes.Vlm, 40],
			[IBitTypes.Llm, 0],
			[IBitTypes.Llm, null],
			[IBitTypes.Stt, 20],
			[IBitTypes.Stt, 10],
			[IBitTypes.Tts, 95],
			[IBitTypes.Tts, 0],
			[IBitTypes.Tts, null],
		]);
	});
});
