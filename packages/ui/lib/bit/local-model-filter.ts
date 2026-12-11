import { asArray } from "../response-shape";
import type { IBit } from "../schema";
import { IBitTypes } from "../schema";
import { supportsCustomRequestParams } from "./custom-request-params";
import { isNativeOnlyProviderName } from "./external-model-providers";

const LLM_BIT_TYPES: ReadonlySet<string> = new Set([
	IBitTypes.Llm,
	IBitTypes.Vlm,
]);

/** Provider names whose LLM/VLM models start an embedded llama.cpp runtime. */
export const LLAMA_CPP_PROVIDER_NAMES: ReadonlySet<string> = new Set(["local"]);

/** Provider names whose LLM/VLM models require Apple's MLX runtime. */
export const MLX_PROVIDER_NAMES: ReadonlySet<string> = new Set(["mlx"]);

/** @deprecated Prefer the runtime-specific provider sets. */
export const LOCAL_LLM_PROVIDER_NAMES: ReadonlySet<string> =
	LLAMA_CPP_PROVIDER_NAMES;

/** Provider of Bits a model host on one of the user's devices serves (plan §3.8). */
export const DEVICE_PROVIDER_NAME = "device";

export interface LocalModelHostCapabilities {
	canHostLlamaCPP: boolean;
	canHostMLX: boolean;
	canUseNativeAgentProviders?: boolean;
	/** `ICapabilities.deviceModels`: this host can reach a device's models (the desktop connector); never the web. */
	deviceModels?: boolean;
}

function normalizedProviderName(bit: IBit): string | undefined {
	const providerName = bit.parameters?.provider?.provider_name;
	return typeof providerName === "string"
		? providerName.trim().toLowerCase()
		: undefined;
}

export function isLlamaCppLlmModel(bit: IBit): boolean {
	const providerName = normalizedProviderName(bit);
	return (
		typeof providerName === "string" &&
		LLAMA_CPP_PROVIDER_NAMES.has(providerName)
	);
}

export function isMlxLlmModel(bit: IBit): boolean {
	const providerName = normalizedProviderName(bit);
	return (
		typeof providerName === "string" && MLX_PROVIDER_NAMES.has(providerName)
	);
}

export function isLocalLlmModel(bit: IBit): boolean {
	return isLlamaCppLlmModel(bit) || isMlxLlmModel(bit);
}

/** A Bit served by a model host on one of the user's devices: LLM, VLM or embedding. */
export function isDeviceModelBit(bit: IBit): boolean {
	return normalizedProviderName(bit) === DEVICE_PROVIDER_NAME;
}

/** The device a device Bit's model runs on; `undefined` for any other Bit. */
export function deviceOfModelBit(bit: IBit): string | undefined {
	if (!isDeviceModelBit(bit)) return undefined;
	const deviceId = bit.parameters?.provider?.params?.device_id;
	return typeof deviceId === "string" && deviceId ? deviceId : undefined;
}

/** Whether the hub can run this model itself, whatever the client can host. */
export function hasRemoteImplementation(bit: IBit): boolean {
	return Boolean(bit.parameters?.remote);
}

export function isHostableLlmModel(
	bit: IBit,
	capabilities: LocalModelHostCapabilities,
): boolean {
	if (isNativeOnlyProviderName(normalizedProviderName(bit))) {
		return capabilities.canUseNativeAgentProviders === true;
	}
	// Only a host with a device connector reaches a device's models; runs
	// elsewhere (the web, the cloud) skip them (plan §3.8).
	if (isDeviceModelBit(bit)) return capabilities.deviceModels === true;
	if (isMlxLlmModel(bit)) return capabilities.canHostMLX;
	if (!isLlamaCppLlmModel(bit)) return true;
	if (capabilities.canHostLlamaCPP) return true;

	// The llama.cpp and MLX capabilities describe text-generation runtimes. An
	// embedding or speech model declares the same `Local` provider but runs
	// somewhere else entirely, and a browser can still use it when the model
	// names a remote implementation the hub serves.
	return (
		!LLM_BIT_TYPES.has(bit.type) &&
		bit.type !== IBitTypes.SystemOne &&
		hasRemoteImplementation(bit)
	);
}

/** Return the normalized access tier declared by a hosted LLM/VLM bit. */
export function getLlmModelTier(bit: IBit): string | undefined {
	const tier = bit.parameters?.provider?.params?.tier;
	return typeof tier === "string" && tier.trim()
		? tier.trim().toUpperCase()
		: undefined;
}

export function isFreeLlmModel(bit: IBit): boolean {
	return getLlmModelTier(bit) === "FREE";
}

export function isHostedLlmProviderName(providerName?: null | string): boolean {
	const normalized = providerName?.trim().toLowerCase() ?? "";
	return (
		normalized === "premium" ||
		normalized === "internal" ||
		normalized === "hosted" ||
		normalized.startsWith("hosted:")
	);
}

export function isHostedLlmModel(bit: IBit): boolean {
	return isHostedLlmProviderName(
		bit.parameters?.provider?.provider_name as string | undefined,
	);
}

/**
 * A model the cloud can answer with: a hosted one, or one on the person's own provider that the
 * API relays to. Models on a device and personal agent accounts only run where they are installed.
 */
export function isCloudRunnableLlmModel(bit: IBit): boolean {
	return (
		isHostedLlmModel(bit) ||
		supportsCustomRequestParams(bit.parameters?.provider?.provider_name)
	);
}

/**
 * Drop local models whose runtime is unavailable on the current host.
 */
export function filterHostableLlmModels(
	models: IBit[],
	capabilities: LocalModelHostCapabilities,
): IBit[] {
	if (
		capabilities.canHostLlamaCPP &&
		capabilities.canHostMLX &&
		capabilities.canUseNativeAgentProviders &&
		capabilities.deviceModels
	)
		return models;
	return models.filter((model) => isHostableLlmModel(model, capabilities));
}

/**
 * Profile bit references are stored as `<hub>:<id>`, but the hub a bit *reports*
 * is not necessarily the hub it is served from — a bit reachable through
 * `api.flow-like.com` can still carry `api.alpha.flow-like.com` in `hub`. Every
 * other surface (model cards, the model catalog, the hub's own
 * `/profile/{id}/bits`) therefore decides membership on the id alone.
 */
export function profileBitIds(
	refs: readonly string[] | undefined,
): Set<string> {
	return new Set(asArray(refs).map((ref) => ref.split(":").pop() ?? ref));
}

/**
 * The LLM/VLM models a FlowPilot surface may offer: the profile's own models
 * plus the user's custom library, minus runtimes this host cannot serve.
 */
export function selectProfileLlmModels(
	catalogBits: readonly IBit[] | undefined,
	customBits: readonly IBit[] | undefined,
	profileBitRefs: readonly string[] | undefined,
	capabilities: LocalModelHostCapabilities,
): IBit[] {
	if (!catalogBits || !profileBitRefs) return [];
	const ids = profileBitIds(profileBitRefs);
	// Callers pass query data straight through; a restored or garbled listing is not a list.
	const profileModels = asArray(catalogBits).filter(
		(bit) => ids.has(bit.id) && LLM_BIT_TYPES.has(bit.type),
	);
	const seen = new Set(profileModels.map((bit) => bit.id));
	const ownModels = asArray(customBits).filter(
		(bit) => !seen.has(bit.id) && LLM_BIT_TYPES.has(bit.type),
	);
	return filterHostableLlmModels(
		[...ownModels, ...profileModels],
		capabilities,
	);
}
