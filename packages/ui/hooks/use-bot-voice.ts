"use client";

import { useQuery } from "@tanstack/react-query";
import { isHostedAudioProvider } from "../lib/bit/hosted-audio";
import {
	type BotSpeechVoice,
	speechBitReference,
	speechCharacterLimit,
} from "../lib/realtime/bot-call-speech";
import { type IBit, IBitTypes } from "../lib/schema/bit/bit";
import { useBackend } from "../state/backend-state";
import type { IBackendState } from "../state/backend-state";
import type { ISpeakRequest } from "../state/backend-state/audio-state";

/** Local voices answer with WAV, hosted ones with MP3. */
export function speakRequest(
	voice: BotSpeechVoice,
	text: string,
): ISpeakRequest {
	return {
		bit_id: voice.bitId,
		text,
		local: voice.local,
		...(voice.voice ? { voice: voice.voice } : {}),
		format: voice.local ? "wav" : "mp3",
	};
}

export function voiceOf(
	bit: IBit,
	local: boolean,
	hub?: string,
): BotSpeechVoice {
	return {
		bitId: local && (hub || bit.hub) ? `${hub ?? bit.hub}:${bit.id}` : bit.id,
		local,
		voice:
			typeof bit.parameters?.default_voice === "string"
				? bit.parameters.default_voice.trim() || undefined
				: undefined,
		maxInputCharacters: speechCharacterLimit(
			bit.parameters?.max_input_characters,
		),
	};
}

export function isLocalVoice(bit: IBit): boolean {
	const provider = bit.parameters?.provider?.provider_name;
	return (
		typeof provider === "string" &&
		provider.trim().toLowerCase() === "local:any-tts"
	);
}

export const pinnedVoiceKey = (
	pin: string | null | undefined,
	desktop: boolean,
	localOnly: boolean,
) => ["bot-voice", pin ?? null, desktop, localOnly] as const;

/**
 * The voice a bot's `tts_model` pin speaks with on this device. A hosted voice is sent the text,
 * so `localOnly` (encrypted chats) accepts only voices installed here.
 */
export async function resolvePinnedVoice(
	backend: Pick<IBackendState, "bitState">,
	pin: string,
	desktop: boolean,
	localOnly: boolean,
): Promise<BotSpeechVoice | null> {
	const reference = speechBitReference(pin);
	const bit = await backend.bitState.getBit(reference.id, reference.hub);
	if (bit.type !== IBitTypes.Tts) return null;
	if (isHostedAudioProvider(bit.parameters?.provider?.provider_name))
		return localOnly ? null : voiceOf(bit, false);
	if (
		desktop &&
		isLocalVoice(bit) &&
		(await backend.bitState.isBitInstalled(bit))
	)
		return voiceOf(bit, true, reference.hub);
	return null;
}

/** The pinned voice, or null while it resolves, when nothing is pinned or it cannot speak here. */
export function useBotVoice(
	pin: string | null | undefined,
	localOnly: boolean,
): BotSpeechVoice | null {
	const backend = useBackend();
	const desktop = backend.capabilities?.().canExecuteLocally ?? false;
	const query = useQuery({
		queryKey: pinnedVoiceKey(pin, desktop, localOnly),
		enabled: Boolean(pin && backend.audioState),
		queryFn: () =>
			pin ? resolvePinnedVoice(backend, pin, desktop, localOnly) : null,
		staleTime: 30_000,
		retry: false,
	});
	return query.data ?? null;
}
