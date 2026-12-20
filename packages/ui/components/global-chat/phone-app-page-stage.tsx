"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowUpIcon, ChevronUpIcon, XIcon } from "lucide-react";
import {
	type FormEvent,
	type ReactNode,
	type PointerEvent as ReactPointerEvent,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { createPortal } from "react-dom";
import { IRole } from "../../lib/schema/llm/history";
import { cn } from "../../lib/utils";
import type { IMessage } from "../../state/global-chat/global-chat-db";
import {
	type InlineAppPage,
	useGlobalChatStore,
} from "../../state/global-chat/global-chat-store";
import {
	claimInlineAppPageStageHost,
	releaseInlineAppPageStageHost,
	stageInlineAppPage,
	unstageInlineAppPage,
	useInlineAppPageStage,
} from "../../state/global-chat/inline-app-page-stage";
import { BotAvatar } from "../bots/bot-avatar";
import { joinContentText } from "../interfaces/chat-default/inline-segments";
import {
	InlineAppPageSlot,
	subscribeToInlineAppPagePresentation,
} from "./inline-app-page-runtime";
import type { GlobalChatBotView } from "./use-global-chat-bot";

/** How far the dock is pulled up before the chat shows. */
const PULL_UP_PX = 40;

function isTextEntry(element: Element | null): boolean {
	if (!(element instanceof HTMLElement)) return false;
	if (element.isContentEditable) return true;
	if (element instanceof HTMLTextAreaElement) return true;
	if (!(element instanceof HTMLInputElement)) return false;
	return ![
		"button",
		"checkbox",
		"color",
		"file",
		"image",
		"radio",
		"range",
		"reset",
		"submit",
	].includes(element.type);
}

function plainLine(text: string): string {
	const paragraphs = text
		.replace(/```[\s\S]*?```/g, " ")
		.split(/\n\s*\n/)
		.map((paragraph) =>
			paragraph
				.replace(/[*_`#>]+/g, "")
				.replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
				.replace(/\s+/g, " ")
				.trim(),
		)
		.filter(Boolean);
	return paragraphs.at(-1) ?? "";
}

function lastAssistantLine(messages: readonly IMessage[]): string {
	for (let index = messages.length - 1; index >= 0; index -= 1) {
		const message = messages[index];
		if (message.inner.role !== IRole.Assistant) continue;
		const line = plainLine(joinContentText(message.inner.content));
		if (line) return line;
	}
	return "";
}

/**
 * Which page fills a phone's screen. A page the bot opens comes up on its own; one that was
 * already open when the chat mounted waits for the user. Pages that close leave the stage.
 */
export function usePhoneAppPageStage(phone: boolean): InlineAppPage | null {
	const pages = useGlobalChatStore((state) => state.inlineAppPages);
	const stagedPageId = useInlineAppPageStage((state) => state.stagedPageId);
	const knownRef = useRef<Set<string> | null>(null);

	useEffect(() => {
		const open = pages.filter((page) => !page.closed).map((page) => page.id);
		const known = knownRef.current;
		knownRef.current = new Set(open);
		if (!phone || known === null) return;
		const fresh = open.filter((id) => !known.has(id));
		const newest = fresh.at(-1);
		if (newest) stageInlineAppPage(newest);
	}, [pages, phone]);

	useEffect(() => {
		if (!phone) return;
		return subscribeToInlineAppPagePresentation((detail) => {
			const page = useGlobalChatStore
				.getState()
				.inlineAppPages.find(
					(candidate) =>
						!candidate.closed &&
						candidate.appId === detail.appId &&
						(detail.eventId === undefined ||
							candidate.eventId === detail.eventId),
				);
			if (page) stageInlineAppPage(page.id);
		});
	}, [phone]);

	const staged = phone
		? (pages.find((page) => page.id === stagedPageId && !page.closed) ?? null)
		: null;
	useEffect(() => {
		if (stagedPageId && !staged && phone) unstageInlineAppPage(stagedPageId);
	}, [stagedPageId, staged, phone]);
	return staged;
}

/** Only one mounted chat draws the stage, so a page never gets two slots. */
export function usePhoneAppPageStageHost(phone: boolean): boolean {
	const owner = useId();
	const hostOwner = useInlineAppPageStage((state) => state.hostOwner);
	useEffect(() => {
		if (!phone) return;
		return () => releaseInlineAppPageStageHost(owner);
	}, [owner, phone]);
	useEffect(() => {
		if (phone && hostOwner === null) claimInlineAppPageStageHost(owner);
	}, [owner, phone, hostOwner]);
	return phone && hostOwner === owner;
}

interface PhoneAppPageStageProps {
	page: InlineAppPage;
	bot: GlobalChatBotView;
	working: boolean;
	/** The replies this chat's live turns are streaming. */
	liveMessages: readonly IMessage[];
	/** A tool approval the bot waits for; answered right in the dock. */
	prompt?: ReactNode;
	/** Resolves false when the text did not go out, so the composer keeps it. */
	onSend: (text: string) => Promise<boolean>;
	onStop?: () => void;
	onShowChat: () => void;
	onClose: (page: InlineAppPage) => void;
}

/**
 * A page a bot opened, filling the phone. The chat shrinks into a dock below it: the bot's latest
 * line, Stop while it works, Chat, Close, and a composer to steer it.
 */
export function PhoneAppPageStage({
	page,
	bot,
	working,
	liveMessages,
	prompt,
	onSend,
	onStop,
	onShowChat,
	onClose,
}: Readonly<PhoneAppPageStageProps>) {
	const { t } = useTranslation("chat");
	const rootRef = useRef<HTMLDivElement>(null);
	const slotRef = useRef<HTMLDivElement>(null);
	const inputRef = useRef<HTMLInputElement>(null);
	const [typingInPage, setTypingInPage] = useState(false);
	const messages = useGlobalChatStore((state) => state.messages);
	const asking = useGlobalChatStore((state) =>
		state.activeInteractions.some(
			(interaction) => interaction.status === "pending",
		),
	);

	const line = useMemo(() => {
		if (asking)
			return t("pageStage.asking", "{{name}} is asking you something", {
				name: bot.name,
			});
		const live = working ? lastAssistantLine(liveMessages) : "";
		if (working)
			return (
				live ||
				t("pageStage.working", "{{name}} is working on it…", {
					name: bot.name,
				})
			);
		return (
			lastAssistantLine(messages) ||
			t("pageStage.idle", "{{name}} opened this page for you", {
				name: bot.name,
			})
		);
	}, [asking, working, liveMessages, messages, bot.name, t]);

	useEffect(() => {
		rootRef.current?.focus({ preventScroll: true });
	}, []);

	useEffect(() => {
		const slot = slotRef.current;
		if (!slot) return;
		const onFocusIn = (event: FocusEvent) =>
			setTypingInPage(isTextEntry(event.target as Element | null));
		const onFocusOut = () => {
			requestAnimationFrame(() => {
				const active = document.activeElement;
				setTypingInPage(
					Boolean(active && slot.contains(active)) && isTextEntry(active),
				);
			});
		};
		slot.addEventListener("focusin", onFocusIn);
		slot.addEventListener("focusout", onFocusOut);
		return () => {
			slot.removeEventListener("focusin", onFocusIn);
			slot.removeEventListener("focusout", onFocusOut);
		};
	}, []);

	const pullStart = useRef<number | null>(null);
	const onPullDown = (event: ReactPointerEvent) => {
		if ((event.target as Element).closest("button, input, a")) return;
		pullStart.current = event.clientY;
	};
	const onPullUp = (event: ReactPointerEvent) => {
		const start = pullStart.current;
		pullStart.current = null;
		if (start !== null && start - event.clientY > PULL_UP_PX) onShowChat();
	};

	const askBot = () => {
		(document.activeElement as HTMLElement | null)?.blur();
		setTypingInPage(false);
		requestAnimationFrame(() => inputRef.current?.focus());
	};

	if (typeof document === "undefined") return null;
	return createPortal(
		<div
			// biome-ignore lint/a11y/useSemanticElements: a modal <dialog> lives in the top layer, above the toasts a steer failure raises
			role="dialog"
			ref={rootRef}
			aria-modal="true"
			aria-label={t("pageStage.dialogLabel", "{{page}}, opened by {{name}}", {
				page: page.name,
				name: bot.name,
			})}
			tabIndex={-1}
			data-slot="app-page-stage"
			className="fixed inset-x-0 top-0 z-10000 flex h-vvh flex-col bg-background text-foreground outline-none"
		>
			<div className="shrink-0 bg-background pt-safe" />
			<div ref={slotRef} className="relative flex min-h-0 flex-1 flex-col">
				<InlineAppPageSlot
					pageId={page.id}
					role="region"
					aria-label={page.name}
					className="relative flex min-h-0 flex-1 flex-col overflow-hidden bg-background contain-[layout_paint]"
				/>
			</div>
			{typingInPage ? (
				<div
					className="flex h-13 shrink-0 items-center gap-2.5 border-t border-border bg-card pr-1.5 pl-3"
					data-slot="app-page-stage-typing"
				>
					<BotAvatar
						appearance={bot.appearance}
						size={28}
						agentState={working ? "working" : "idle"}
						decorative
					/>
					<button
						type="button"
						onPointerDown={(event) => event.preventDefault()}
						onClick={askBot}
						className="h-11 min-w-0 flex-1 truncate text-left text-[15px] outline-none focus-visible:ring-2 focus-visible:ring-ring"
					>
						{t("pageStage.askAbout", "Ask {{name}}", { name: bot.name })}
					</button>
					<button
						type="button"
						onClick={() =>
							(document.activeElement as HTMLElement | null)?.blur()
						}
						className="h-11 rounded-full px-3 text-[16px] font-semibold text-primary outline-none focus-visible:ring-2 focus-visible:ring-ring"
					>
						{t("pageStage.done", "Done")}
					</button>
				</div>
			) : (
				<section
					aria-label={t("pageStage.dockLabel", "Chat with {{name}}", {
						name: bot.name,
					})}
					onPointerDown={onPullDown}
					onPointerUp={onPullUp}
					onPointerCancel={() => {
						pullStart.current = null;
					}}
					className="relative shrink-0 touch-pan-x rounded-t-[22px] border-t border-border bg-card px-3 pt-1.5 pb-[calc(var(--fl-safe-bottom,env(safe-area-inset-bottom,0px))+0.5rem)] shadow-[0_-10px_30px_rgb(0_0_0/0.18)]"
					data-slot="app-page-dock"
				>
					<button
						type="button"
						onClick={onShowChat}
						aria-label={t(
							"pageStage.showChatLabel",
							"Show the chat with {{name}}",
							{
								name: bot.name,
							},
						)}
						className="mx-auto flex h-5 w-16 items-center justify-center rounded-full outline-none focus-visible:ring-2 focus-visible:ring-ring"
					>
						<span className="h-1.25 w-9 rounded-full bg-muted-foreground/40" />
					</button>
					{prompt && (
						<div className="mb-2 max-h-[45dvh] overflow-y-auto overscroll-contain">
							{prompt}
						</div>
					)}
					<div className="flex min-h-11 items-center gap-2.5">
						<BotAvatar
							appearance={bot.appearance}
							size={32}
							agentState={asking ? "needs-you" : working ? "working" : "idle"}
							decorative
						/>
						<p
							className="line-clamp-2 min-w-0 flex-1 text-[15px] leading-snug"
							aria-live="polite"
						>
							{line}
						</p>
						{working && onStop && (
							<button
								type="button"
								onClick={onStop}
								className="h-10 shrink-0 rounded-full border border-border bg-background px-4 text-[14px] font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring"
							>
								{t("pageStage.stop", "Stop")}
							</button>
						)}
						<button
							type="button"
							onClick={onShowChat}
							aria-label={t(
								"pageStage.showChatLabel",
								"Show the chat with {{name}}",
								{
									name: bot.name,
								},
							)}
							className={cn(
								"flex h-10 shrink-0 items-center gap-1 rounded-full pr-3 pl-3.5 text-[14px] font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring",
								asking
									? "bg-primary text-primary-foreground"
									: "bg-muted text-foreground",
							)}
						>
							{asking
								? t("pageStage.answer", "Answer")
								: t("pageStage.showChat", "Chat")}
							<ChevronUpIcon className="size-4" aria-hidden />
						</button>
						<button
							type="button"
							onClick={() => onClose(page)}
							aria-label={t("pageStage.close", "Close {{name}}", {
								name: page.name,
							})}
							className="flex size-11 shrink-0 items-center justify-center rounded-full text-muted-foreground outline-none hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
						>
							<XIcon className="size-5" aria-hidden />
						</button>
					</div>
					<DockComposer
						inputRef={inputRef}
						placeholder={t(
							"pageStage.composerPlaceholder",
							"Tell {{name}} what to change",
							{
								name: bot.name,
							},
						)}
						onSend={onSend}
					/>
				</section>
			)}
		</div>,
		document.body,
	);
}

function DockComposer({
	inputRef,
	placeholder,
	onSend,
}: Readonly<{
	inputRef: React.RefObject<HTMLInputElement | null>;
	placeholder: string;
	onSend: (text: string) => Promise<boolean>;
}>) {
	const { t } = useTranslation("chat");
	const [text, setText] = useState("");
	const submit = (event: FormEvent) => {
		event.preventDefault();
		const content = text.trim();
		if (!content) return;
		setText("");
		void onSend(content).then((sent) => {
			if (!sent) setText((current) => current || content);
		});
	};
	return (
		<form
			onSubmit={submit}
			className="mt-2 flex h-12 items-center gap-2 rounded-full border border-border bg-background pr-1.5 pl-4"
		>
			<input
				ref={inputRef}
				value={text}
				onChange={(event) => setText(event.target.value)}
				placeholder={placeholder}
				aria-label={placeholder}
				enterKeyHint="send"
				className="min-w-0 flex-1 bg-transparent text-base outline-none placeholder:text-muted-foreground"
			/>
			<button
				type="submit"
				disabled={!text.trim()}
				aria-label={t("pageStage.send", "Send")}
				className="flex size-9 shrink-0 items-center justify-center rounded-full bg-foreground text-background outline-none transition-opacity focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-30"
			>
				<ArrowUpIcon className="size-4.5" aria-hidden />
			</button>
		</form>
	);
}
