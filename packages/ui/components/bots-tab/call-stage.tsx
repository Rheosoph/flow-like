"use client";

import { useTranslation } from "@flow-like/locales";
import {
	AudioLinesIcon,
	ChevronDownIcon,
	ChevronUpIcon,
	HandIcon,
	LoaderCircleIcon,
	MicIcon,
	MicOffIcon,
	MonitorOffIcon,
	MonitorUpIcon,
	PhoneOffIcon,
	TriangleAlertIcon,
	VideoIcon,
	VideoOffIcon,
} from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import type {
	CallLink,
	CallParticipantView,
	ConversationCallState,
} from "../../hooks/use-conversation-call";
import { formatClock } from "../../lib/realtime/conversation-call";
import { cn } from "../../lib/utils";
import { IdentityAvatar } from "../identity/identity-avatar";
import { Button } from "../ui/button";
import { CallVideoTile } from "./call-video-tile";
import type { BotActivity } from "./conversation-activity-line";
import type { CrewDirectory } from "./use-crew-directory";

export type CallBarState = Pick<
	ConversationCallState,
	| "live"
	| "joined"
	| "join"
	| "leave"
	| "toggleMute"
	| "listening"
	| "transcriptDraft"
	| "canListen"
	| "botsPresent"
	| "setListening"
	| "speakingBot"
	| "interruptSpeech"
	| "cameraOn"
	| "screenSharing"
	| "canUseCamera"
	| "canShareScreen"
	| "mediaPending"
	| "mediaError"
	| "toggleCamera"
	| "toggleScreenShare"
	| "videos"
> &
	Partial<
		Pick<
			ConversationCallState,
			"micBlocked" | "awaitingReply" | "speechText" | "speechProgress"
		>
	>;

/** Where a call with one bot stands, from the caller's side. */
export type CallTurn =
	| "blocked"
	| "speaking"
	| "muted"
	| "thinking"
	| "deaf"
	| "hearing"
	| "listening";

export function callTurn(state: {
	micBlocked: boolean;
	botSpeaking: boolean;
	muted: boolean;
	botWorking: boolean;
	listening: boolean;
	/** Your voice is coming in. */
	heard: boolean;
	/** Words of yours are already transcribed, so you are saying more. */
	drafting: boolean;
}): CallTurn {
	if (state.micBlocked) return "blocked";
	if (state.botSpeaking) return "speaking";
	if (state.muted) return "muted";
	if (!state.listening) return "deaf";
	if (state.drafting) return "hearing";
	if (state.botWorking) return "thinking";
	return state.heard ? "hearing" : "listening";
}

/** The part of a spoken text around the point playback has reached. */
export function captionWindow(
	text: string,
	ratio: number | null,
	span = 180,
): { said: string; rest: string } {
	if (ratio === null) return { said: text.slice(0, span), rest: "" };
	const reached = Math.round(text.length * Math.max(0, Math.min(1, ratio)));
	const at =
		reached >= text.length ? text.length : text.lastIndexOf(" ", reached) + 1;
	let start = Math.max(0, at - Math.round(span * 0.45));
	if (start > 0) {
		const space = text.indexOf(" ", start);
		if (space !== -1 && space < at) start = space + 1;
	}
	let end = Math.min(text.length, start + span);
	if (end < text.length) {
		const space = text.lastIndexOf(" ", end);
		if (space > at) end = space;
	}
	return { said: text.slice(start, at), rest: text.slice(at, end) };
}

export function useElapsed(since: number | null): number {
	const [origin] = useState(() => since ?? Date.now());
	const start = since ?? origin;
	const [now, setNow] = useState(() => Date.now());
	useEffect(() => {
		const timer = setInterval(() => setNow(Date.now()), 1000);
		return () => clearInterval(timer);
	}, []);
	return Math.max(0, now - start);
}

function useSpeechCaption(call: CallBarState, active: boolean) {
	const [caption, setCaption] = useState<{ said: string; rest: string } | null>(
		null,
	);
	const { speechText, speechProgress } = call;
	useEffect(() => {
		if (!active) {
			setCaption(null);
			return;
		}
		const read = () => {
			const text = speechText?.()?.trim();
			if (!text) {
				setCaption(null);
				return;
			}
			const progress = speechProgress?.();
			const next = captionWindow(
				text,
				progress && progress.durationMs > 0
					? progress.elapsedMs / progress.durationMs
					: null,
			);
			setCaption((current) =>
				current?.said === next.said && current.rest === next.rest
					? current
					: next,
			);
		};
		read();
		const timer = setInterval(read, 250);
		return () => clearInterval(timer);
	}, [active, speechText, speechProgress]);
	return caption;
}

const BAR_HEIGHTS = ["h-2", "h-3.5", "h-2.5", "h-3"] as const;
const BAR_DELAYS = ["0ms", "150ms", "300ms", "100ms"] as const;
const PRESSED = "bg-foreground text-background hover:bg-foreground/90";
const NOTICE =
	"mx-4 mb-3 flex items-start gap-2 rounded-xl border border-warning-line bg-warning-bg px-3 py-2 text-sm text-warning";

function LevelBars({ active }: Readonly<{ active: boolean }>) {
	return (
		<span aria-hidden className="flex h-3.5 items-center gap-0.5">
			{BAR_HEIGHTS.map((height, index) => (
				<span
					key={height}
					className={cn(
						"w-0.5 rounded-full bg-current",
						active ? `${height} motion-safe:animate-pulse` : "h-1",
					)}
					style={{ animationDelay: BAR_DELAYS[index] }}
				/>
			))}
		</span>
	);
}

/** A round call button with its word underneath. `tone` "on" marks a toggle that is active. */
function RoundControl({
	label,
	word,
	tone,
	disabledHint,
	disabled,
	onClick,
	children,
}: Readonly<{
	label: string;
	word: string;
	tone: "on" | "off" | "danger";
	/** Why the control cannot be used here. */
	disabledHint?: string;
	disabled?: boolean;
	onClick: () => void;
	children: ReactNode;
}>) {
	return (
		<div className="flex w-16 flex-col items-center gap-1">
			<Button
				type="button"
				variant={tone === "danger" ? "destructive" : "secondary"}
				size="icon"
				className={cn("size-11 rounded-full", tone === "on" && PRESSED)}
				aria-label={label}
				aria-pressed={tone === "danger" ? undefined : tone === "on"}
				title={disabledHint ?? label}
				disabled={disabled}
				onClick={onClick}
			>
				{children}
			</Button>
			<span className="text-[11px] leading-none text-muted-foreground">
				{word}
			</span>
		</div>
	);
}

function InterruptButton({
	botName,
	onInterrupt,
}: Readonly<{ botName: string; onInterrupt: () => void }>) {
	const { t } = useTranslation("bots");
	return (
		<Button
			type="button"
			size="sm"
			className={cn("h-10 rounded-full px-5", PRESSED)}
			data-slot="call-interrupt"
			onClick={onInterrupt}
			aria-label={t("crew.call.interrupt", "Interrupt {{name}}", {
				name: botName,
			})}
			aria-keyshortcuts="Escape"
			title={t("crew.call.interruptHint", "Interrupt {{name}} (Esc)", {
				name: botName,
			})}
		>
			<HandIcon aria-hidden />
			{t("crew.call.interruptShort", "Interrupt")}
		</Button>
	);
}

/** Lets bots read your side of the call; off until you switch it on, and unavailable without a speech model. */
function BotsHearControl({ call }: Readonly<{ call: CallBarState }>) {
	const { t } = useTranslation("bots");
	const hint = call.canListen
		? t(
				"crew.call.listenHint",
				"Your microphone is transcribed on your device or your speech model and posted as text. Bots can read it, and saying a bot's name wakes it.",
			)
		: t(
				"crew.call.listenNeedsModel",
				"Add a speech-to-text model to your profile to let bots listen.",
			);
	return (
		<div
			data-slot="call-listen-toggle"
			title={hint}
			className="flex w-16 flex-col items-center gap-1"
		>
			<Button
				type="button"
				role="switch"
				variant="secondary"
				size="icon"
				className={cn("size-11 rounded-full", call.listening && PRESSED)}
				aria-checked={call.listening}
				aria-label={t("crew.call.listen", "Let bots listen")}
				aria-description={hint}
				disabled={!call.canListen}
				onClick={() => call.setListening(!call.listening)}
			>
				<AudioLinesIcon aria-hidden />
			</Button>
			<span className="text-[11px] leading-none text-muted-foreground">
				{t("crew.call.stage.botsWord", "Bots")}
			</span>
		</div>
	);
}

function linkOf(person: CallParticipantView): CallLink {
	return person.link ?? "live";
}

function usePersonState(person: CallParticipantView, name: string): string {
	const { t } = useTranslation("bots");
	const link = linkOf(person);
	if (link === "connecting")
		return t("crew.call.stage.connectingPerson", "{{name}} is connecting", {
			name,
		});
	if (link === "silent")
		return t("crew.call.stage.noSoundPerson", "No sound from {{name}}", {
			name,
		});
	if (person.listening)
		return t("crew.call.transcribedPerson", "{{name}} lets bots listen", {
			name,
		});
	if (person.speaking)
		return t("crew.call.speaking", "{{name}} is speaking", { name });
	return person.muted
		? t("crew.call.mutedPerson", "{{name}} is muted", { name })
		: name;
}

function PersonStatus({ person }: Readonly<{ person: CallParticipantView }>) {
	const { t } = useTranslation("bots");
	const link = linkOf(person);
	if (link === "connecting")
		return (
			<>
				<LoaderCircleIcon
					className="size-3 motion-safe:animate-spin"
					aria-hidden
				/>
				{t("crew.call.stage.connecting", "Connecting")}
			</>
		);
	if (link === "silent")
		return (
			<>
				<TriangleAlertIcon className="size-3" aria-hidden />
				{t("crew.call.stage.noSound", "No sound")}
			</>
		);
	if (person.muted)
		return (
			<>
				<MicOffIcon className="size-3" aria-hidden />
				{t("crew.call.stage.mutedShort", "Muted")}
			</>
		);
	if (!person.speaking) return null;
	return (
		<>
			<LevelBars active />
			{t("crew.call.stage.speakingNow", "Speaking")}
		</>
	);
}

function PersonTile({
	person,
	name,
}: Readonly<{ person: CallParticipantView; name: string }>) {
	const link = linkOf(person);
	const state = usePersonState(person, name);
	const talking = person.speaking && link === "live";
	return (
		<li
			data-speaking={person.speaking}
			data-link={link}
			aria-label={state}
			title={state}
			className={cn(
				"flex w-28 min-w-0 flex-col items-center gap-1 rounded-xl border-2 bg-card px-2 py-3 transition-colors",
				talking && "border-primary",
				link === "connecting" && "border-dashed",
				link === "silent" && "border-warning-line",
			)}
		>
			<span className={cn("relative flex", link !== "live" && "opacity-60")}>
				<IdentityAvatar subject={person.sub} size={44} />
				{person.listening && (
					<span
						data-slot="call-listening-badge"
						className="absolute -top-1 -right-1 flex size-4 items-center justify-center rounded-full bg-primary text-primary-foreground ring-2 ring-card"
					>
						<AudioLinesIcon className="size-2.5" aria-hidden />
					</span>
				)}
			</span>
			<span className="max-w-full truncate text-sm font-medium">{name}</span>
			<span
				className={cn(
					"flex h-4 items-center gap-1 text-xs text-muted-foreground",
					link === "silent" && "text-warning",
					talking && "text-primary",
				)}
			>
				<PersonStatus person={person} />
			</span>
		</li>
	);
}

function BotTile({ botId, name }: Readonly<{ botId: string; name: string }>) {
	const { t } = useTranslation("bots");
	return (
		<div
			data-slot="call-bot-tile"
			className="flex w-28 min-w-0 flex-col items-center gap-1 rounded-xl border-2 border-primary bg-card px-2 py-3"
		>
			<IdentityAvatar subject={botId} size={44} animated />
			<span className="max-w-full truncate text-sm font-medium">{name}</span>
			<span className="flex h-4 items-center gap-1 text-xs text-primary">
				<LevelBars active />
				{t("crew.call.stage.speakingNow", "Speaking")}
			</span>
		</div>
	);
}

function BotFace({ botId, turn }: Readonly<{ botId: string; turn: CallTurn }>) {
	return (
		<div className="relative flex size-32 items-center justify-center">
			{turn === "speaking" && (
				<span
					aria-hidden
					className="absolute inset-6 rounded-[28%] border-2 border-primary motion-safe:animate-ping [animation-duration:1.8s]"
				/>
			)}
			{turn === "thinking" && (
				<span
					aria-hidden
					className="absolute inset-1 rounded-full border-2 border-dashed border-muted-foreground/50 motion-safe:animate-spin [animation-duration:9s]"
				/>
			)}
			<span
				aria-hidden
				className={cn(
					"absolute inset-3 rounded-[28%] border-2 border-transparent transition-colors",
					turn === "hearing" && "border-primary motion-safe:animate-pulse",
					turn === "blocked" && "border-warning-line",
				)}
			/>
			<IdentityAvatar subject={botId} size={88} animated />
		</div>
	);
}

/** What is being said, or what to do next, under the bot's face. */
function BotCaption({
	call,
	name,
	turn,
	statusText,
}: Readonly<{
	call: CallBarState;
	name: string;
	turn: CallTurn;
	statusText?: string;
}>) {
	const { t } = useTranslation("bots");
	const caption = useSpeechCaption(call, turn === "speaking");
	if (turn === "listening")
		return (
			<p className="text-sm text-muted-foreground">
				{t(
					"crew.call.stage.hint",
					"Just talk. {{name}} answers when you pause.",
					{ name },
				)}
			</p>
		);
	if (turn === "hearing")
		return call.transcriptDraft ? (
			<output
				data-slot="call-transcript-draft"
				aria-label={t("crew.call.liveTranscript", "Live transcript")}
				className="line-clamp-3 text-base leading-snug font-medium"
			>
				{call.transcriptDraft}
			</output>
		) : null;
	if (turn === "thinking")
		return statusText ? (
			<p className="line-clamp-2 text-sm text-muted-foreground">{statusText}</p>
		) : null;
	if (turn === "speaking")
		return caption ? (
			<p
				data-slot="call-caption"
				className="line-clamp-3 text-base leading-snug font-medium"
			>
				{caption.said}
				<span className="text-muted-foreground">{caption.rest}</span>
			</p>
		) : null;
	if (turn !== "deaf") return null;
	return call.canListen ? (
		<Button
			type="button"
			size="sm"
			className="rounded-full"
			onClick={() => call.setListening(true)}
		>
			<AudioLinesIcon aria-hidden />
			{t("crew.call.stage.letListen", "Let {{name}} listen", { name })}
		</Button>
	) : (
		<p className="text-sm text-muted-foreground">
			{t(
				"crew.call.listenNeedsModel",
				"Add a speech-to-text model to your profile to let bots listen.",
			)}
		</p>
	);
}

function BotStage({
	call,
	botId,
	name,
	turn,
	statusText,
}: Readonly<{
	call: CallBarState;
	botId: string;
	name: string;
	turn: CallTurn;
	statusText?: string;
}>) {
	const { t } = useTranslation("bots");
	const label = {
		blocked: t("crew.call.stage.cantHear", "Can't hear you"),
		speaking: t("crew.call.stage.speakingNow", "Speaking"),
		muted: t("crew.call.stage.muted", "You are muted"),
		thinking: t("crew.call.stage.thinking", "Thinking"),
		deaf: t("crew.call.stage.notListening", "{{name}} isn't listening yet", {
			name,
		}),
		hearing: t("crew.call.stage.hearing", "Hearing you"),
		listening: t("crew.call.stage.listening", "Listening"),
	}[turn];
	const lively = turn === "hearing" || turn === "speaking";
	return (
		<div className="flex flex-col items-center px-6 pb-4 text-center">
			<BotFace botId={botId} turn={turn} />
			<p className="mt-1 text-lg leading-tight font-semibold">{name}</p>
			<p
				data-slot="call-turn"
				data-turn={turn}
				aria-live="polite"
				className={cn(
					"mt-1 flex h-6 items-center gap-2 text-sm font-medium text-muted-foreground",
					lively && "text-primary",
					turn === "blocked" && "text-warning",
				)}
			>
				{(turn === "hearing" || turn === "listening") && (
					<LevelBars active={turn === "hearing"} />
				)}
				{label}
			</p>
			<div className="mt-2 flex h-20 w-full max-w-md flex-col items-center justify-start gap-1.5 overflow-hidden text-pretty">
				<BotCaption
					call={call}
					name={name}
					turn={turn}
					statusText={statusText}
				/>
			</div>
		</div>
	);
}

function PeopleStage({
	call,
	people,
	speakingBot,
	directory,
}: Readonly<{
	call: CallBarState;
	people: readonly CallParticipantView[];
	speakingBot: string | null;
	directory: CrewDirectory;
}>) {
	const { t } = useTranslation("bots");
	const videos = [...(call.videos ?? [])].sort(
		(a, b) => Number(b.kind === "screen") - Number(a.kind === "screen"),
	);
	return (
		<div className="flex flex-col gap-2 px-4 pb-3">
			{videos.length > 0 && (
				<div
					data-slot="call-video-grid"
					className="grid max-h-[45vh] grid-cols-2 gap-2 overflow-y-auto"
				>
					{videos.map((video) => (
						<CallVideoTile
							key={video.id}
							video={video}
							name={directory(video.sub).name}
						/>
					))}
				</div>
			)}
			<div className="flex flex-wrap justify-center gap-2">
				<ul className="contents">
					{people.map((p) => (
						<PersonTile key={p.sub} person={p} name={directory(p.sub).name} />
					))}
				</ul>
				{speakingBot !== null && (
					<BotTile botId={speakingBot} name={directory(speakingBot).name} />
				)}
			</div>
			{call.listening && call.transcriptDraft && (
				<output
					data-slot="call-transcript-draft"
					aria-label={t("crew.call.liveTranscript", "Live transcript")}
					className="block max-h-16 overflow-y-auto text-sm text-muted-foreground"
				>
					{call.transcriptDraft}
				</output>
			)}
		</div>
	);
}

function StageNotices({
	micBlocked,
	silentName,
	mediaError,
}: Readonly<{
	micBlocked: boolean;
	/** Someone who is connected while none of their sound arrives. */
	silentName: string | null;
	mediaError?: string | null;
}>) {
	const { t } = useTranslation("bots");
	return (
		<>
			{micBlocked && (
				<p role="alert" data-slot="call-mic-blocked" className={NOTICE}>
					<TriangleAlertIcon className="mt-0.5 size-4 shrink-0" aria-hidden />
					{t(
						"crew.call.stage.micBlocked",
						"Your microphone is sending no sound. Check that it isn't muted on your device or in use by another app.",
					)}
				</p>
			)}
			{silentName !== null && (
				<p role="alert" data-slot="call-no-sound" className={NOTICE}>
					<TriangleAlertIcon className="mt-0.5 size-4 shrink-0" aria-hidden />
					{t(
						"crew.call.stage.noSoundHint",
						"{{name}} is connected, but their sound isn't arriving. Ask them to leave the call and join again.",
						{ name: silentName },
					)}
				</p>
			)}
			{mediaError && (
				<p role="alert" className="px-4 pb-3 text-sm text-destructive">
					{mediaError}
				</p>
			)}
		</>
	);
}

function CameraControl({ call }: Readonly<{ call: CallBarState }>) {
	const { t } = useTranslation("bots");
	return (
		<>
			<RoundControl
				label={
					call.cameraOn
						? t("crew.call.cameraOff", "Turn camera off")
						: t("crew.call.cameraOn", "Turn camera on")
				}
				word={t("crew.call.stage.cameraWord", "Camera")}
				tone={call.cameraOn ? "on" : "off"}
				disabled={!call.canUseCamera || Boolean(call.mediaPending)}
				disabledHint={
					call.canUseCamera
						? undefined
						: t(
								"crew.call.cameraUnsupported",
								"Camera sharing is unavailable on this device.",
							)
				}
				onClick={() => void call.toggleCamera()}
			>
				{call.cameraOn ? (
					<VideoIcon aria-hidden />
				) : (
					<VideoOffIcon aria-hidden />
				)}
			</RoundControl>
		</>
	);
}

function ShareControl({ call }: Readonly<{ call: CallBarState }>) {
	const { t } = useTranslation("bots");
	return (
		<>
			<RoundControl
				label={
					call.screenSharing
						? t("crew.call.screenOff", "Stop sharing screen")
						: t("crew.call.screenOn", "Share screen")
				}
				word={t("crew.call.stage.shareWord", "Share")}
				tone={call.screenSharing ? "on" : "off"}
				disabled={!call.canShareScreen || Boolean(call.mediaPending)}
				disabledHint={
					call.canShareScreen
						? undefined
						: t(
								"crew.call.screenUnsupported",
								"Screen sharing is unavailable here. Use a supported desktop browser.",
							)
				}
				onClick={() => void call.toggleScreenShare()}
			>
				{call.screenSharing ? (
					<MonitorOffIcon aria-hidden />
				) : (
					<MonitorUpIcon aria-hidden />
				)}
			</RoundControl>
		</>
	);
}

function MediaControls({ call }: Readonly<{ call: CallBarState }>) {
	return (
		<>
			<CameraControl call={call} />
			<ShareControl call={call} />
			{call.botsPresent && <BotsHearControl call={call} />}
		</>
	);
}

interface StageFacts {
	people: readonly CallParticipantView[];
	muted: boolean;
	micBlocked: boolean;
	speakingBot: string | null;
	turn: CallTurn;
	statusText?: string;
	silentName: string | null;
}

const workOf = (
	activity: readonly BotActivity[] | undefined,
	bot: string | null | undefined,
) => {
	const working = (entry: BotActivity) =>
		entry.botId === bot && entry.status !== "waiting";
	return activity?.find(working);
};

const stageFacts = (
	call: CallBarState,
	me: string | null | undefined,
	directory: CrewDirectory,
	bot: string | null | undefined,
	activity: readonly BotActivity[] | undefined,
): StageFacts => {
	const people = call.live?.participants ?? [];
	const mine = people.find((p) => p.sub === me);
	const muted = Boolean(mine?.muted);
	const micBlocked = Boolean(call.micBlocked) && !muted;
	const speakingBot = call.speakingBot ?? null;
	const working = workOf(activity, bot);
	const lost = (p: CallParticipantView) =>
		p.sub !== me && linkOf(p) === "silent";
	const silent = people.find(lost);
	return {
		people,
		muted,
		micBlocked,
		speakingBot,
		turn: callTurn({
			micBlocked,
			botSpeaking: speakingBot !== null,
			muted,
			botWorking: Boolean(working ?? call.awaitingReply),
			listening: call.listening,
			heard: Boolean(mine?.speaking),
			drafting: Boolean(call.transcriptDraft),
		}),
		statusText: working?.statusText,
		silentName: silent ? directory(silent.sub).name : null,
	};
};

function CollapsedPeople({
	people,
	bot,
	directory,
}: Readonly<{
	people: readonly CallParticipantView[];
	bot?: string | null;
	directory: CrewDirectory;
}>) {
	return (
		<ul className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden p-0.5">
			{bot ? (
				<li className="flex items-center gap-2 text-sm font-medium">
					<IdentityAvatar subject={bot} size={28} />
					<span className="truncate">{directory(bot).name}</span>
				</li>
			) : (
				people.map((p) => (
					<li
						key={p.sub}
						data-speaking={p.speaking}
						className={cn(
							"flex rounded-full ring-2",
							p.speaking ? "ring-primary" : "ring-transparent",
						)}
						title={directory(p.sub).name}
					>
						<IdentityAvatar subject={p.sub} size={28} />
					</li>
				))
			)}
		</ul>
	);
}

/** The call you are in: who is there and how well they reach you, what is being said, and the controls. */
export function CallStage({
	call,
	me,
	directory,
	bot,
	activity,
	mediaError,
}: Readonly<{
	call: CallBarState;
	me?: string | null;
	directory: CrewDirectory;
	/** The bot a one-to-one call is with; the stage then follows its turn. */
	bot?: string | null;
	activity?: readonly BotActivity[];
	mediaError?: string | null;
}>) {
	const { t } = useTranslation("bots");
	const [collapsed, setCollapsed] = useState(false);
	const elapsed = useElapsed(call.live?.startedAt ?? null);
	if (!call.live) return null;
	const facts = stageFacts(call, me, directory, bot, activity);
	const muteLabel = facts.muted
		? t("crew.call.unmute", "Unmute microphone")
		: t("crew.call.mute", "Mute microphone");
	const leaveLabel = t("crew.call.leave", "Leave call");
	const toggle = collapsed
		? t("crew.call.stage.expand", "Show the call")
		: t("crew.call.stage.shrink", "Shrink the call");
	const micIcon = facts.muted ? (
		<MicOffIcon aria-hidden />
	) : (
		<MicIcon aria-hidden />
	);
	const clock = (
		<span
			className="text-xs tabular-nums text-muted-foreground"
			data-slot="call-duration"
		>
			{formatClock(elapsed)}
		</span>
	);
	const collapse = (
		<Button
			type="button"
			variant="ghost"
			size="icon"
			className="size-9 shrink-0 rounded-full text-muted-foreground"
			aria-label={toggle}
			aria-expanded={!collapsed}
			title={toggle}
			onClick={() => setCollapsed((value) => !value)}
		>
			{collapsed ? (
				<ChevronDownIcon aria-hidden />
			) : (
				<ChevronUpIcon aria-hidden />
			)}
		</Button>
	);
	const notices = (
		<StageNotices
			micBlocked={facts.micBlocked}
			silentName={facts.silentName}
			mediaError={mediaError}
		/>
	);
	const interrupt = facts.speakingBot !== null && (
		<InterruptButton
			botName={directory(facts.speakingBot).name}
			onInterrupt={call.interruptSpeech}
		/>
	);
	if (collapsed) {
		return (
			<section
				data-slot="conversation-call-bar"
				data-stage="collapsed"
				aria-label={t("crew.call.live", "Call in progress")}
				className="shrink-0 border-b bg-muted/40"
			>
				<div className="flex items-center gap-2 px-3 py-2">
					{collapse}
					<CollapsedPeople
						people={facts.people}
						bot={bot}
						directory={directory}
					/>
					{clock}
					<Button
						type="button"
						variant="ghost"
						size="icon"
						className="shrink-0"
						aria-pressed={facts.muted}
						aria-label={muteLabel}
						title={muteLabel}
						onClick={call.toggleMute}
					>
						{micIcon}
					</Button>
					<Button
						type="button"
						variant="destructive"
						size="icon"
						className="shrink-0"
						aria-label={leaveLabel}
						title={leaveLabel}
						onClick={() => void call.leave()}
					>
						<PhoneOffIcon aria-hidden />
					</Button>
				</div>
				{notices}
			</section>
		);
	}
	return (
		<section
			data-slot="conversation-call-bar"
			data-stage="open"
			aria-label={t("crew.call.live", "Call in progress")}
			className="shrink-0 border-b bg-muted/40"
		>
			<div className="flex items-center justify-between px-2 pt-1">
				{collapse}
				{clock}
				<span className="size-9" aria-hidden />
			</div>
			{bot ? (
				<BotStage
					call={call}
					botId={bot}
					name={directory(bot).name}
					turn={facts.turn}
					statusText={facts.statusText}
				/>
			) : (
				<PeopleStage
					call={call}
					people={facts.people}
					speakingBot={facts.speakingBot}
					directory={directory}
				/>
			)}
			{notices}
			{!bot && interrupt && (
				<div className="flex justify-center px-3 pb-3">{interrupt}</div>
			)}
			<div className="flex flex-wrap items-start justify-center gap-x-2 gap-y-3 px-3 pb-3">
				<RoundControl
					label={muteLabel}
					word={
						facts.muted
							? t("crew.call.stage.unmuteWord", "Unmute")
							: t("crew.call.stage.muteWord", "Mute")
					}
					tone={facts.muted ? "on" : "off"}
					onClick={call.toggleMute}
				>
					{micIcon}
				</RoundControl>
				{bot ? interrupt : <MediaControls call={call} />}
				<RoundControl
					label={leaveLabel}
					word={
						bot
							? t("crew.call.stage.endWord", "End")
							: t("crew.call.stage.leaveWord", "Leave")
					}
					tone="danger"
					onClick={() => void call.leave()}
				>
					<PhoneOffIcon aria-hidden />
				</RoundControl>
			</div>
		</section>
	);
}
