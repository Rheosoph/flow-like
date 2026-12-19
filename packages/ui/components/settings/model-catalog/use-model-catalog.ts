"use client";

import { useQuery } from "@tanstack/react-query";
import { useCallback, useMemo } from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import { Bit } from "../../../lib/bit/bit";
import { isNativeOnlyProviderName } from "../../../lib/bit/external-model-providers";
import { filterHostableLlmModels } from "../../../lib/bit/local-model-filter";
import { isMlxModelBit } from "../../../lib/bit/mlx-model-pack";
import {
	MODEL_BIT_TYPES,
	listableModels,
	searchAllBitsOfType,
} from "../../../lib/bit/model-listing";
import {
	type ModelPrice,
	type PriceDeployment,
	type PriceTier,
	bitPrice,
	priceTiers,
} from "../../../lib/bit/model-pricing";
import { asArray } from "../../../lib/response-shape";
import type { IBit } from "../../../lib/schema/bit/bit";
import { IBitTypes } from "../../../lib/schema/bit/bit";
import type { ILlmParameters } from "../../../lib/schema/bit/bit/llm-parameters";
import type { SearchIndexOptions } from "../../../lib/search-index";
import { useBackend } from "../../../state/backend-state";
import { supportsRemoteEmbeddingExecution } from "../../ui/model-card";

export type RunFilter = "hosted" | "local" | "ownKey";

const LLM_LIKE_TYPES = new Set([IBitTypes.Llm, IBitTypes.Vlm]);

export function providerName(bit: IBit): string {
	return (
		(bit.parameters as ILlmParameters | undefined)?.provider?.provider_name ??
		""
	);
}

export function isHostedModel(bit: IBit): boolean {
	if (isNativeOnlyProviderName(providerName(bit))) return false;
	// An MLX root looks artifact-free but downloads its inline manifest locally,
	// so it is never hosted — and never runnable in the browser.
	if (isMlxModelBit(bit)) return false;
	return (
		(bit.dependencies?.length ?? 0) === 0 &&
		((bit.size ?? 0) === 0 || !bit.download_link)
	);
}

/** The catalog's own view of where a model runs, before a card resolves its pack size. */
export function catalogDeployment(bit: IBit): PriceDeployment {
	if (bit.type === IBitTypes.Forecasting) return "native";
	if (isHostedModel(bit) || supportsRemoteEmbeddingExecution(bit))
		return "hosted";
	return "local";
}

export function runKind(bit: IBit, price: ModelPrice): RunFilter {
	if (price.kind === "ownKey") return "ownKey";
	return catalogDeployment(bit) === "hosted" ? "hosted" : "local";
}

export const MODEL_SEARCH_OPTIONS: SearchIndexOptions<IBit> = {
	fields: [
		"meta.en.name",
		"meta.en.description",
		"meta.en.long_description",
		"meta.en.tags",
		"id",
		"type",
		"authors",
		"file_name",
		"hub",
		"parameters.provider.provider_name",
		"parameters.provider.model_id",
	],
	boost: {
		"meta.en.name": 4,
		id: 2,
		"parameters.provider.provider_name": 2,
		type: 1.5,
		"meta.en.description": 1,
		"meta.en.long_description": 0.5,
	},
};

const UNLISTED: ModelPrice = { kind: "unlisted" };

/** Bits an image embedding model pulls in, which the catalog does not list on their own. */
function useImageEmbeddingParts(foundBits: readonly IBit[], enabled: boolean) {
	const backend = useBackend();
	const imageEmbeddings = useMemo(
		() => foundBits.filter((bit) => bit.type === IBitTypes.ImageEmbedding),
		[foundBits],
	);
	const parts = useQuery({
		queryKey: [
			"model-catalog",
			"image-embedding-parts",
			imageEmbeddings.map((bit) => bit.id),
		],
		enabled: enabled && imageEmbeddings.length > 0,
		staleTime: 5 * 60_000,
		queryFn: async () => {
			// Best effort: a model whose dependencies cannot be resolved must not
			// take down the whole catalog with an unhandled rejection.
			const dependencies = await Promise.allSettled(
				imageEmbeddings.map((bit) =>
					Bit.fromObject(bit).setBackend(backend).fetchDependencies(),
				),
			);
			return dependencies.flatMap((result) => {
				if (result.status === "rejected") {
					console.warn(
						"Failed to resolve image embedding dependencies",
						result.reason,
					);
					return [];
				}
				return (result.value.bits ?? [])
					.filter((bit) => bit.type !== IBitTypes.ImageEmbedding)
					.map((bit) => bit.id);
			});
		},
	});
	return useMemo(() => new Set(parts.data ?? []), [parts.data]);
}

/**
 * The model catalog as `/settings/ai` lists it: every model of the hub plus the person's own
 * library, minus what this host cannot run, with prices, price tiers and profile membership.
 * The settings page and the catalog picker read it through the same queries.
 */
export function useModelCatalog({
	webMode = false,
	enabled = true,
}: Readonly<{ webMode?: boolean; enabled?: boolean }> = {}) {
	const backend = useBackend();
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
		enabled,
	);
	const ready = enabled && typeof profile.data !== "undefined";
	const foundBits = useInvoke(
		searchAllBitsOfType,
		backend.bitState,
		[MODEL_BIT_TYPES],
		ready,
		[profile.data?.id ?? ""],
	);
	const customBits = useInvoke(
		backend.bitState.listCustomBits,
		backend.bitState,
		[],
		ready,
		[profile.data?.id ?? ""],
	);

	const customBitIds = useMemo(
		() => new Set(asArray(customBits.data).map((bit) => bit.id)),
		[customBits.data],
	);

	const allBits = useMemo(() => {
		const merged = new Map<string, IBit>();
		for (const bit of listableModels(asArray(foundBits.data)))
			merged.set(bit.id, bit);
		for (const bit of asArray(customBits.data)) merged.set(bit.id, bit);
		return Array.from(merged.values());
	}, [foundBits.data, customBits.data]);

	const {
		canHostLlamaCPP,
		canHostMLX,
		canUseNativeAgentProviders,
		deviceModels,
	} = backend.capabilities();
	const hostableBits = useMemo(
		() =>
			filterHostableLlmModels(allBits, {
				canHostLlamaCPP,
				canHostMLX,
				canUseNativeAgentProviders: !webMode && canUseNativeAgentProviders,
				deviceModels,
			}),
		[
			allBits,
			canHostLlamaCPP,
			canHostMLX,
			canUseNativeAgentProviders,
			deviceModels,
			webMode,
		],
	);

	const foundList = useMemo(() => asArray(foundBits.data), [foundBits.data]);
	const blacklist = useImageEmbeddingParts(foundList, ready);

	const catalogBits = useMemo(
		() =>
			hostableBits.filter((bit) => {
				if (blacklist.has(bit.id) || bit.meta?.en === undefined) return false;
				// The web app only lists chat and decision models it can host.
				if (
					webMode &&
					(LLM_LIKE_TYPES.has(bit.type) || bit.type === IBitTypes.SystemOne)
				)
					return isHostedModel(bit);
				return true;
			}),
		[hostableBits, blacklist, webMode],
	);

	const prices = useMemo(
		() =>
			new Map(
				catalogBits.map((bit) => [
					bit.id,
					bitPrice(bit, catalogDeployment(bit)),
				]),
			),
		[catalogBits],
	);
	const tiers = useMemo<Map<string, PriceTier>>(
		() =>
			priceTiers(
				catalogBits.map((bit) => ({
					id: bit.id,
					type: bit.type,
					price: prices.get(bit.id) ?? UNLISTED,
				})),
			),
		[catalogBits, prices],
	);
	const priceOf = useCallback(
		(bit: IBit) => prices.get(bit.id) ?? UNLISTED,
		[prices],
	);

	const profileBitIds = useMemo(
		() => new Set(profile.data?.bits?.map((id) => id.split(":").pop()) ?? []),
		[profile.data],
	);

	/**
	 * Custom bits are a user-owned library — the whole catalog lists them so
	 * credentials are entered once — but a model only counts as "mine" once it
	 * is added to the active profile, exactly like a public bit.
	 */
	const isMine = useCallback(
		(bit: IBit) => profileBitIds.has(bit.id),
		[profileBitIds],
	);

	return {
		profile,
		foundBits,
		customBits,
		customBitIds,
		hostableBits,
		catalogBits,
		prices,
		priceOf,
		tiers,
		profileBitIds,
		isMine,
	};
}
