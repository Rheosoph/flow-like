"use client";

import { useTranslation } from "@flow-like/locales";
import LoaderCircleIcon from "lucide-react/dist/esm/icons/loader-circle.js";
import SquareIcon from "lucide-react/dist/esm/icons/square.js";
import Volume2Icon from "lucide-react/dist/esm/icons/volume-2.js";
import {
	type ReactNode,
	createContext,
	useCallback,
	useContext,
	useEffect,
	useId,
	useMemo,
	useSyncExternalStore,
} from "react";
import { toast } from "sonner";
import { speakRequest, useBotVoice } from "../../../hooks/use-bot-voice";
import { callSpeechText } from "../../../lib/realtime/call-speech-text";
import {
	type ReadAloudPhase,
	readAloud,
} from "../../../lib/realtime/read-aloud";
import { cn } from "../../../lib/utils";
import { useBackend } from "../../../state/backend-state";
import { TouchMenuRow } from "./message-touch-menu";
import { ROOM_ACTION_CLASS } from "./room-message-actions";

interface MessageVoices {
	pinOf: (botId: string | undefined) => string | null | undefined;
	localOnly: boolean;
	owner: string;
}

const MessageVoicesContext = createContext<MessageVoices | null>(null);

/**
 * Replies of a bot that pins a voice (`tts_model`) get a read-aloud action. `pinOf` gets the
 * message's `storageBotId`, unset in a bot's own chat. An encrypted chat reads only with voices
 * on this device, because a hosted voice is sent the text. Closing the chat stops its reading.
 */
export function MessageVoicesProvider({
	pinOf,
	localOnly,
	children,
}: Readonly<{
	pinOf: MessageVoices["pinOf"];
	localOnly: boolean;
	children: ReactNode;
}>) {
	const owner = useId();
	useEffect(() => () => readAloud().stop(owner), [owner]);
	const value = useMemo(
		() => ({ pinOf, localOnly, owner }),
		[pinOf, localOnly, owner],
	);
	return (
		<MessageVoicesContext.Provider value={value}>
			{children}
		</MessageVoicesContext.Provider>
	);
}

interface ReadAloudProps {
	botId?: string;
	messageId: string;
	text: string;
	variant: "inline" | "room" | "menu";
}

function useReadAloud(
	voices: MessageVoices,
	pin: string,
	messageId: string,
	text: string,
): { phase: ReadAloudPhase | null; toggle: () => void } | null {
	const { t } = useTranslation("chat");
	const audio = useBackend().audioState;
	const voice = useBotVoice(pin, voices.localOnly);
	const speakable = useMemo(
		() => Boolean(voice) && callSpeechText(text) !== "",
		[voice, text],
	);
	const reader = readAloud();
	const key = `${voices.owner}:${messageId}`;
	const phase = useSyncExternalStore(
		reader.subscribe,
		() => {
			const state = reader.getState();
			return state?.key === key ? state.phase : null;
		},
		() => null,
	);
	const toggle = useCallback(() => {
		if (phase) {
			reader.stop();
			return;
		}
		if (!audio || !voice) return;
		reader
			.start({
				key,
				owner: voices.owner,
				text,
				maxInputCharacters: voice.maxInputCharacters,
				synthesize: (piece) => audio.speak(speakRequest(voice, piece)),
			})
			.catch((cause) => {
				console.warn("Reading a reply aloud failed", cause);
				toast.error(
					t("readAloudFailed", "This reply could not be read aloud."),
				);
			});
	}, [phase, reader, voices.owner, audio, voice, key, text, t]);
	return audio && voice && speakable ? { phase, toggle } : null;
}

function ReadAloudIcon({
	phase,
	className,
}: Readonly<{ phase: ReadAloudPhase | null; className?: string }>) {
	if (phase === "preparing")
		return (
			<LoaderCircleIcon
				aria-hidden
				className={cn(className, "animate-spin motion-reduce:animate-none")}
			/>
		);
	if (phase === "playing")
		return (
			<SquareIcon
				aria-hidden
				className={cn(className, "scale-75 fill-current")}
			/>
		);
	return <Volume2Icon aria-hidden className={className} />;
}

function ReadAloudControl({
	voices,
	pin,
	messageId,
	text,
	variant,
}: Readonly<
	Omit<ReadAloudProps, "botId"> & { voices: MessageVoices; pin: string }
>) {
	const { t } = useTranslation("chat");
	const control = useReadAloud(voices, pin, messageId, text);
	if (!control) return null;
	const label = control.phase
		? t("stopReadingAloud", "Stop reading aloud")
		: t("readAloud", "Read aloud");
	if (variant === "menu")
		return (
			<TouchMenuRow
				icon={<ReadAloudIcon phase={control.phase} />}
				label={label}
				onSelect={control.toggle}
			/>
		);
	return (
		<button
			type="button"
			title={label}
			aria-label={label}
			aria-pressed={control.phase !== null}
			data-fl-chat-read-aloud
			onClick={control.toggle}
			className={
				variant === "room"
					? ROOM_ACTION_CLASS
					: cn(
							"transition-colors hover:text-foreground",
							control.phase ? "text-foreground" : "text-muted-foreground",
						)
			}
		>
			<ReadAloudIcon
				phase={control.phase}
				className={variant === "room" ? "size-4" : "w-4 h-4"}
			/>
		</button>
	);
}

/** Read aloud beside a reply's copy action: under the reply, on a room's hover bar or in the touch menu. */
export function ReadAloudAction(props: Readonly<ReadAloudProps>) {
	const voices = useContext(MessageVoicesContext);
	const pin = voices?.pinOf(props.botId);
	return voices && pin ? (
		<ReadAloudControl
			voices={voices}
			pin={pin}
			messageId={props.messageId}
			text={props.text}
			variant={props.variant}
		/>
	) : null;
}
