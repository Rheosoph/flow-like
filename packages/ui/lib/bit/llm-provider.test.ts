import { expect, test } from "bun:test";
import { type IBit, IBitTypes } from "../schema/bit/bit";
import { IModelApiSurface } from "../schema/bit/bit/llm-parameters";
import {
	buildHostedLlmBit,
	llmApiSurfaceOptions,
	selectLlmProvider,
} from "./llm-provider";

test("hosted LLM and VLM saves omit local files and projectors", () => {
	for (const type of [IBitTypes.Llm, IBitTypes.Vlm]) {
		for (const provider_name of ["hosted:azure", "hosted:bedrock"]) {
			const bit = {
				type,
				download_link: "https://example.test/model.gguf",
				file_name: "model.gguf",
				size: 100,
				dependencies: ["hub:projector"],
				parameters: { provider: { provider_name, model_id: "deployment" } },
			} as IBit;
			const hosted = buildHostedLlmBit(bit);
			expect(hosted.download_link).toBeNull();
			expect(hosted.file_name).toBeNull();
			expect(hosted.dependencies).toEqual([]);
			expect(hosted.size).toBe(0);
			expect(hosted.parameters).toBe(bit.parameters);
			const local = {
				...bit,
				parameters: { provider: { provider_name: "Local" } },
			};
			expect(buildHostedLlmBit(local)).toBe(local);
		}
	}
});

test("Azure and Bedrock saves require a model ID and trim surrounding whitespace", () => {
	for (const type of [IBitTypes.Llm, IBitTypes.Vlm]) {
		for (const provider_name of ["hosted:azure", "hosted:bedrock"]) {
			for (const model_id of [undefined, null, "", " \t "]) {
				expect(() =>
					buildHostedLlmBit({
						type,
						parameters: { provider: { provider_name, model_id } },
					} as IBit),
				).toThrow(
					provider_name === "hosted:azure" ? "deployment name" : "model ID",
				);
			}
			const bit = {
				type,
				parameters: {
					pricing: { input_micro_usd: 10 },
					provider: {
						provider_name,
						model_id: "  deployment \n",
						params: { tier: "TEAM" },
					},
				},
			} as IBit;
			const saved = buildHostedLlmBit(bit);
			expect(saved.parameters.provider.model_id).toBe("deployment");
			expect(saved.parameters.provider.params).toEqual({ tier: "TEAM" });
			expect(saved.parameters.pricing).toBe(bit.parameters.pricing);
			expect(bit.parameters.provider.model_id).toBe("  deployment \n");
		}
	}
});

test("Azure and Bedrock hosted models retain either supported API surface", () => {
	for (const name of ["hosted:azure", "hosted:bedrock", "hosted:openai"]) {
		for (const surface of [
			IModelApiSurface.ChatCompletions,
			IModelApiSurface.Responses,
		]) {
			expect(llmApiSurfaceOptions(name).map(({ value }) => value)).toContain(
				surface,
			);
			const selected = selectLlmProvider(
				{
					provider_name: "custom:openai",
					api_surface: surface,
					model_id: "deployment-name",
					params: {
						tier: "TEAM",
						endpoint: "https://private.test",
						api_key: "key",
					},
				},
				name,
			);
			expect(selected.api_surface).toBe(surface);
			expect(selected.model_id).toBe("deployment-name");
			expect(selected.params).toEqual({ tier: "TEAM" });
		}
	}
});

test("switching a Responses model to OpenRouter resets its API surface", () => {
	const provider = selectLlmProvider(
		{
			provider_name: "hosted:azure",
			api_surface: IModelApiSurface.Responses,
		},
		"Hosted",
	);
	expect(provider.api_surface).toBe(IModelApiSurface.ChatCompletions);
	expect(llmApiSurfaceOptions("hosted:openrouter")).toHaveLength(1);
	expect(llmApiSurfaceOptions("Local")).toEqual([]);
	for (const local of ["Local", "MLX"]) {
		expect(selectLlmProvider(provider, local).provider_name).toBe(local);
	}
});
