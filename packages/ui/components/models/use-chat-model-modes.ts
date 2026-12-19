"use client";

import { useTranslation } from "@flow-like/locales";
import { useCallback, useEffect, useMemo, useReducer } from "react";
import { useInvoke } from "../../hooks/use-invoke";
import { selectProfileLlmModels } from "../../lib/bit/local-model-filter";
import { type IBit, IBitTypes } from "../../lib/schema/bit/bit";
import { useBackend } from "../../state/backend-state";
import {
	AGENT_MODEL_KEY,
	AGENT_MODEL_PROVIDER_KEY,
	useGlobalChatStore,
} from "../../state/global-chat/global-chat-store";
import { useAgentSelection } from "../global-chat/hero-variants/use-agent-selection";
import { rememberedModelForProvider } from "../global-chat/model-selection";
import {
	CHAT_MODEL_MODE_IDS,
	type ChatModelChoice,
	type ChatModelModeId,
	type ChatModelModeModels,
	deriveChatModelModes,
	parseChatModelModeId,
	resolveChatModelChoice,
} from "./chat-model-modes";

/** The mode last picked in the chip's menu; the model itself lives in the chat selection. */
const PICKED_MODE_KEY = "flow-like.chat.model-mode";
const LLM_QUERY = { bit_types: [IBitTypes.Llm, IBitTypes.Vlm] };

/** Names of catalog models picked in this session before the profile lists them. */
const pickedNames = new Map<string, string>();

function readPickedMode(): ChatModelModeId | null {
	try {
		return parseChatModelModeId(localStorage.getItem(PICKED_MODE_KEY));
	} catch {
		return null;
	}
}

function writePickedMode(mode: ChatModelModeId | null) {
	try {
		if (mode) localStorage.setItem(PICKED_MODE_KEY, mode);
		else localStorage.removeItem(PICKED_MODE_KEY);
	} catch {
		// Remembering the mode is best-effort; the model choice itself persists.
	}
}

function forgetModelChoice() {
	try {
		localStorage.removeItem(AGENT_MODEL_KEY);
		localStorage.removeItem(AGENT_MODEL_PROVIDER_KEY);
	} catch {
		// Without storage the choice only lasts this session anyway.
	}
}

export function chatModelName(bit: IBit, language: string): string {
	return bit.meta?.[language]?.name ?? bit.meta?.en?.name ?? bit.id;
}

export interface ChatModelModeOption {
	id: ChatModelModeId;
	label: string;
	/** The model the mode uses now. */
	model: IBit;
	modelName: string;
}

export interface ChatModelModes {
	/** Auto first, then each mode the profile has a model for. */
	options: readonly ChatModelModeOption[];
	choice: ChatModelChoice;
	/** What the chip shows: the mode's name, or the chosen model's. */
	label: string;
	/** The chat models the profile can use on this host, in fallback order. */
	models: readonly IBit[];
	selectedModelId: string;
	isLoading: boolean;
	selectMode: (mode: ChatModelModeId) => void;
	/** Uses a model picked by name, e.g. from the catalog. */
	selectModel: (bit: IBit) => void;
}

/** The profile's chat models on this host, read through the chat selection's own queries. */
function useProfileChatModels() {
	const backend = useBackend();
	const settingsProfile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
		true,
	);
	const profileId = settingsProfile.data?.hub_profile.id;
	const llmBits = useInvoke(
		backend.bitState.searchBits,
		backend.bitState,
		[LLM_QUERY],
		!!settingsProfile.data,
		[profileId],
	);
	const customBits = useInvoke(
		backend.bitState.listCustomBits,
		backend.bitState,
		[],
		!!settingsProfile.data,
		[profileId],
	);
	const {
		canHostLlamaCPP,
		canHostMLX,
		canUseNativeAgentProviders,
		deviceModels,
	} = backend.capabilities();
	const models = useMemo(
		() =>
			selectProfileLlmModels(
				llmBits.data,
				customBits.data,
				settingsProfile.data?.hub_profile.bits,
				{
					canHostLlamaCPP,
					canHostMLX,
					canUseNativeAgentProviders,
					deviceModels,
				},
			),
		[
			llmBits.data,
			customBits.data,
			settingsProfile.data?.hub_profile.bits,
			canHostLlamaCPP,
			canHostMLX,
			canUseNativeAgentProviders,
			deviceModels,
		],
	);
	return {
		models,
		isLoading: settingsProfile.isLoading || llmBits.isLoading,
	};
}

/**
 * The chat model as four plain choices over the existing global chat selection: Auto (no
 * override, so the profile's default model), Fast, Thorough and On this device, each derived from
 * the profile's models; or any model picked by name.
 */
export function useChatModelModes(): ChatModelModes {
	const { t, i18n } = useTranslation("chat");
	const language = i18n.language;
	const selection = useAgentSelection();
	const setSelectedModelId = useGlobalChatStore((s) => s.setSelectedModelId);
	const { models, isLoading } = useProfileChatModels();
	const [, refresh] = useReducer((count: number) => count + 1, 0);

	useEffect(() => {
		const onStorage = (event: StorageEvent) => {
			if (
				event.key === null ||
				[AGENT_MODEL_KEY, AGENT_MODEL_PROVIDER_KEY, PICKED_MODE_KEY].includes(
					event.key,
				)
			)
				refresh();
		};
		window.addEventListener("storage", onStorage);
		return () => window.removeEventListener("storage", onStorage);
	}, []);

	const modeModels = useMemo<ChatModelModeModels>(
		() => deriveChatModelModes(models),
		[models],
	);
	const labels = useMemo<Record<ChatModelModeId, string>>(
		() => ({
			auto: t("models.mode.auto", "Auto"),
			fast: t("models.mode.fast", "Fast"),
			thorough: t("models.mode.thorough", "Thorough"),
			device: t("models.mode.device", "On this device"),
		}),
		[t],
	);
	const options = useMemo(
		() =>
			CHAT_MODEL_MODE_IDS.flatMap((id): ChatModelModeOption[] => {
				const model = modeModels[id];
				return model
					? [
							{
								id,
								label: labels[id],
								model,
								modelName: chatModelName(model, language),
							},
						]
					: [];
			}),
		[modeModels, labels, language],
	);

	const usesProfileModels = selection.provider === "bits";
	const choice = resolveChatModelChoice({
		usesProfileModels,
		overridden: Boolean(rememberedModelForProvider(selection.provider)),
		selectedModelId: selection.selectedModelId,
		pickedMode: readPickedMode(),
		models: modeModels,
	});

	const pickedModel = models.find(
		(bit) => bit.id === selection.selectedModelId,
	);
	const label =
		choice.kind === "mode"
			? labels[choice.mode]
			: usesProfileModels
				? pickedModel
					? chatModelName(pickedModel, language)
					: (pickedNames.get(selection.selectedModelId) ??
						t("models.chosenModel", "Chosen model"))
				: selection.selectedModelName;

	const { setProvider, setSelectedModelId: selectModelId } = selection;
	const switchToProfileModels = useCallback(() => {
		if (!usesProfileModels) setProvider("bits");
	}, [usesProfileModels, setProvider]);

	const selectMode = useCallback(
		(mode: ChatModelModeId) => {
			switchToProfileModels();
			if (mode === "auto") {
				forgetModelChoice();
				writePickedMode(null);
				setSelectedModelId(modeModels.auto?.id ?? "");
			} else {
				const model = modeModels[mode];
				if (!model) return;
				selectModelId(model.id);
				writePickedMode(mode);
			}
			refresh();
		},
		[modeModels, switchToProfileModels, selectModelId, setSelectedModelId],
	);

	const selectModel = useCallback(
		(bit: IBit) => {
			pickedNames.set(bit.id, chatModelName(bit, language));
			switchToProfileModels();
			selectModelId(bit.id);
			writePickedMode(null);
			refresh();
		},
		[language, switchToProfileModels, selectModelId],
	);

	return {
		options,
		choice,
		label,
		models,
		selectedModelId: selection.selectedModelId,
		isLoading,
		selectMode,
		selectModel,
	};
}
