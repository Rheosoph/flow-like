import { type IBit, IBitTypes } from "../schema/bit/bit";
import {
	IModelApiSurface,
	type IModelProvider,
} from "../schema/bit/bit/llm-parameters";

const CHAT = {
	value: IModelApiSurface.ChatCompletions,
	label: "Chat Completions",
};
const RESPONSES = {
	value: IModelApiSurface.Responses,
	label: "Responses",
};

export function isHostedLlmProvider(name?: string | null): boolean {
	const normalized = name?.trim().toLowerCase() ?? "";
	return (
		["premium", "internal", "hosted"].includes(normalized) ||
		normalized.startsWith("hosted:")
	);
}

export function isHostedLlmBit(bit: IBit): boolean {
	return (
		[IBitTypes.Llm, IBitTypes.Vlm].includes(bit.type) &&
		isHostedLlmProvider(bit.parameters?.provider?.provider_name)
	);
}

export function buildHostedLlmBit(bit: IBit): IBit {
	if (!isHostedLlmBit(bit)) return bit;
	const provider = bit.parameters?.provider;
	const name = provider.provider_name.trim().toLowerCase();
	const requiresModelId = ["hosted:azure", "hosted:bedrock"].includes(name);
	const modelId =
		typeof provider.model_id === "string" ? provider.model_id.trim() : "";
	if (requiresModelId && !modelId) {
		throw new Error(
			name === "hosted:azure"
				? "Enter the Azure deployment name."
				: "Enter the Bedrock model ID.",
		);
	}
	return {
		...bit,
		download_link: null,
		file_name: null,
		size: 0,
		dependencies: [],
		parameters:
			requiresModelId && modelId !== provider.model_id
				? { ...bit.parameters, provider: { ...provider, model_id: modelId } }
				: bit.parameters,
	};
}

export function llmApiSurfaceOptions(name?: string | null) {
	const normalized = name?.trim().toLowerCase() ?? "";
	if (["local", "mlx"].includes(normalized)) return [];
	if (
		isHostedLlmProvider(normalized) &&
		!["hosted:openai", "hosted:azure", "hosted:bedrock"].includes(normalized)
	)
		return [CHAT];
	return [CHAT, RESPONSES];
}

export function selectLlmProvider(
	provider: IModelProvider | undefined,
	name: string,
): IModelProvider {
	const api_surface = llmApiSurfaceOptions(name).some(
		(option) => option.value === provider?.api_surface,
	)
		? provider?.api_surface
		: IModelApiSurface.ChatCompletions;
	const params = provider?.params;
	return {
		...provider,
		provider_name: name,
		api_surface,
		...(isHostedLlmProvider(name)
			? {
					params: typeof params?.tier === "string" ? { tier: params.tier } : {},
				}
			: {}),
	};
}
