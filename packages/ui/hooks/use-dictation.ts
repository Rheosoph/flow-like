"use client";

import { useMemo } from "react";
import { clipToWav, transcribeWav } from "../lib/realtime/dictation";
import { useBackend } from "../state/backend-state";
import type { IBot } from "../state/backend-state/bot-state";
import { useSpeechModelState } from "./use-speech-model";

/** A recorded clip as text for the composer's draft. */
export type Dictate = (clip: Blob) => Promise<string>;

export interface DictationOptions {
	enabled?: boolean;
	/** The bot the chat is with: its own speech-to-text model comes first. */
	bot?: Pick<IBot, "stt_model" | "capabilities">;
	/** An end-to-end encrypted chat only uses a model on this device. */
	encrypted?: boolean;
}

/**
 * Dictation with the speech-to-text model a call would use: the bot's own, else the person's.
 * Undefined while there is none, so the composer offers no model dictation.
 */
export function useDictation({
	enabled = true,
	bot,
	encrypted = false,
}: DictationOptions = {}): Dictate | undefined {
	const audio = useBackend().audioState;
	const localOnly =
		encrypted || Boolean(bot?.capabilities?.includes("encryption"));
	const stt = useSpeechModelState(enabled, bot?.stt_model, localOnly).choice;
	return useMemo(
		() =>
			audio && stt
				? async (clip: Blob) => transcribeWav(audio, stt, await clipToWav(clip))
				: undefined,
		[audio, stt],
	);
}
