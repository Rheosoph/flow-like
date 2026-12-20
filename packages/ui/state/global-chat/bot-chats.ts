"use client";

import { useQueryClient } from "@tanstack/react-query";
import { useCallback, useMemo } from "react";
import { isSelfPrincipal } from "../../components/bots-tab/crew-model";
import {
	CHAT_PAGE_ROUTE,
	systemDockBot,
} from "../../components/bots-tab/dock-selection";
import { useApiAccountId } from "../../hooks/use-api-account-id";
import { useBots } from "../../hooks/use-bots";
import { storeConversation, useConversations } from "../../hooks/use-inbox";
import { useClientRouter } from "../../lib/client-navigation";
import { useBackend, useSignedIn } from "../backend-state";
import { type IBot, LOCAL_OWNER_ID } from "../backend-state/bot-state";
import type {
	IConversation,
	IInboxEntry,
	IInboxState,
} from "../backend-state/inbox-state";
import {
	ASSISTANT_BOT_ID,
	FLUX_BOT_ID,
	botConversationId,
	conversationBotId,
	conversationChatId,
	currentConversationId,
} from "./global-chat-bots";
import { type GlobalChatDraft, useGlobalChatStore } from "./global-chat-store";

/** The chat page: every chat, with any bot, person or group. */
export const CHAT_ROUTE = CHAT_PAGE_ROUTE;

/** The most characters of a prompt's first line a new chat takes as its title. */
export const CHAT_TITLE_MAX = 80;

/** A person's 1:1 chat with one of their own bots: the bot's main chat or a further one. */
export interface IBotChat {
	conversationId: string;
	botId: string;
	/** Null for an untitled chat; show the bot's name then. */
	title: string | null;
	/** The bot's main chat, where mail, tasks and notices land. */
	main: boolean;
	lastActivityAt: string;
	unreadCount: number;
	pinnedAt: string | null;
	lastEntry: IInboxEntry | null;
	local: boolean;
}

/** Opens one chat on the focused chat page. */
export function botChatRoute(conversationId: string): string {
	return `${CHAT_ROUTE}?${new URLSearchParams({ conversation: conversationId })}`;
}

/** The focused chat page on a bot's main chat (`flux` and `general` name the built-ins). */
export function botMainChatRoute(botId: string): string {
	return `${CHAT_ROUTE}?${new URLSearchParams({ bot: botId })}`;
}

/** The focused chat page on one of Flux's own sessions. */
export function fluxChatRoute(sessionId: string): string {
	return `${CHAT_ROUTE}?${new URLSearchParams({ bot: FLUX_BOT_ID, session: sessionId })}`;
}

/** The page whose own chat shows the global conversation, so the docked overlay stays closed there. */
export function isChatPage(pathname: string | null | undefined): boolean {
	return pathname?.replace(/\/$/, "") === CHAT_ROUTE;
}

/** A global chat as the focused page names it: its bot (null: Flux) and further chat (null: main). */
export interface ChatPageTarget {
	botId: string | null;
	chatId: string | null;
}

/** The chat a global chat session shows. */
export function chatPageTargetOf(sessionId: string): ChatPageTarget {
	const current = currentConversationId(sessionId);
	return {
		botId: conversationBotId(current),
		chatId: conversationChatId(current),
	};
}

/** The chat a draft is written to. */
export function draftChatTarget(
	draft: Pick<GlobalChatDraft, "botId" | "chatId">,
): ChatPageTarget {
	const botId = draft.botId ?? null;
	return { botId, chatId: botId === null ? null : (draft.chatId ?? null) };
}

/** The focused page's address for a chat; Flux's names `session` when one is given. */
export function chatPageRoute(
	target: ChatPageTarget,
	session?: string | null,
): string {
	if (target.botId === null)
		return session ? fluxChatRoute(session) : botMainChatRoute(FLUX_BOT_ID);
	return target.chatId
		? botChatRoute(target.chatId)
		: botMainChatRoute(target.botId);
}

/** The start page in chat mode, with `botId` picked when given. */
export function newChatRoute(botId?: string | null): string {
	const params = new URLSearchParams({ mode: "chat" });
	if (botId) params.set("bot", botId);
	return `/?${params}`;
}

/** The global chat session that shows a chat: the bot's main chat session, or the further chat's own. */
export function botChatSessionId(
	chat: Pick<IBotChat, "botId" | "conversationId" | "main">,
): string {
	return botConversationId(chat.botId, chat.main ? null : chat.conversationId);
}

/** The reader's own bots whose 1:1 chats are bot chats; Flux keeps its own sessions instead. */
export function ownChatBots(
	bots: readonly IBot[] | undefined,
	me: string | null | undefined,
): ReadonlyMap<string, IBot> {
	return new Map(
		(bots ?? [])
			.filter(
				(bot) =>
					bot.system !== "flux" &&
					(bot.local || isSelfPrincipal(bot.owner_id, me)),
			)
			.map((bot) => [bot.id, bot]),
	);
}

/** The own bot a 1:1 chat is with, or null for any other conversation. */
export function botChatOf(
	conversation: IConversation,
	ownBots: ReadonlyMap<string, IBot>,
): IBotChat | null {
	if (conversation.kind !== "direct") return null;
	const bots = conversation.members.filter((member) => member.kind === "bot");
	const people = conversation.members.filter(
		(member) => member.kind === "user",
	);
	if (bots.length !== 1 || people.length !== 1) return null;
	const bot = ownBots.get(bots[0].principal_id);
	if (!bot) return null;
	return {
		conversationId: conversation.id,
		botId: bot.id,
		title: conversation.title?.trim() || null,
		main: !conversation.extra_chat,
		lastActivityAt: conversation.last_activity_at,
		unreadCount: conversation.unread_count,
		pinnedAt: conversation.pinned_at ?? null,
		lastEntry: conversation.last_entry,
		local: Boolean(conversation.local),
	};
}

const byPinThenActivity = (a: IBotChat, b: IBotChat) =>
	Number(Boolean(b.pinnedAt)) - Number(Boolean(a.pinnedAt)) ||
	(b.pinnedAt ?? "").localeCompare(a.pinnedAt ?? "") ||
	b.lastActivityAt.localeCompare(a.lastActivityAt);

/** Every 1:1 chat with an own bot among `conversations`, pinned first, then newest activity first. */
export function botChatsOf(
	conversations: readonly IConversation[],
	ownBots: ReadonlyMap<string, IBot>,
): IBotChat[] {
	return conversations
		.map((conversation) => botChatOf(conversation, ownBots))
		.filter((chat): chat is IBotChat => chat !== null)
		.sort(byPinThenActivity);
}

/** The bot's chat to show once `leaving` is gone: its newest other chat, null when it has none. */
export function nextBotChat(
	chats: readonly IBotChat[],
	botId: string,
	leaving: string,
): IBotChat | null {
	return (
		chats
			.filter((chat) => chat.botId === botId && chat.conversationId !== leaving)
			.sort((a, b) => b.lastActivityAt.localeCompare(a.lastActivityAt))[0] ??
		null
	);
}

/** The reader the chats are listed for: the account's sub, or `local` for this computer's bots. */
function useChatReader(): string | null {
	const signedIn = useSignedIn();
	const sub = useApiAccountId() ?? null;
	return signedIn ? sub : LOCAL_OWNER_ID;
}

/** Every 1:1 chat with an own bot, pinned first, then newest activity first. */
export function useBotChats(): {
	chats: readonly IBotChat[];
	isLoading: boolean;
} {
	const me = useChatReader();
	const bots = useBots();
	const conversations = useConversations();
	const chats = useMemo(
		() => botChatsOf(conversations.data ?? [], ownChatBots(bots.data, me)),
		[bots.data, conversations.data, me],
	);
	return { chats, isLoading: bots.isLoading || conversations.isLoading };
}

/** A new chat's title: the first line of its first message, only where the server can read it. */
export function chatTitleOf(
	prompt: string,
	bot: Pick<IBot, "capabilities"> | undefined,
): string | undefined {
	if (!bot || bot.capabilities?.includes("encryption")) return undefined;
	const line = prompt.trim().split(/\r?\n/, 1)[0]?.trim() ?? "";
	if (!line) return undefined;
	const chars = Array.from(line);
	return chars.length > CHAT_TITLE_MAX
		? `${chars
				.slice(0, CHAT_TITLE_MAX - 1)
				.join("")
				.trimEnd()}…`
		: line;
}

export interface IStartBotChatInput {
	botId: string;
	prompt: string;
	files?: readonly File[];
}

export interface StartBotChatDeps {
	inbox: IInboxState | null | undefined;
	bots: readonly IBot[] | undefined;
	navigate: (href: string) => void;
	/** Called with the new chat before it opens, so lists can show it at once. */
	onCreated?: (conversation: IConversation) => void;
}

/** The row a start names: a bot by id, the Assistant by `general` (its row once there is one). */
function startBotRow(
	botId: string,
	bots: readonly IBot[] | undefined,
): IBot | undefined {
	if (botId === ASSISTANT_BOT_ID) return systemDockBot("general", bots);
	if (botId === FLUX_BOT_ID) return systemDockBot("flux", bots);
	return bots?.find((bot) => bot.id === botId);
}

/**
 * Starts a new 1:1 chat with an own bot: creates the chat, hands the first message to it as a
 * draft that only that chat sends, and opens it. Flux starts a new local session instead; a bot
 * without an inbox chat (the Assistant without a row, no inbox) gets the message in its main chat.
 */
export async function startBotChat(
	deps: StartBotChatDeps,
	input: IStartBotChatInput,
): Promise<void> {
	const prompt = input.prompt.trim();
	const files = input.files?.length ? [...input.files] : undefined;
	const hasMessage = Boolean(prompt) || Boolean(files);
	const chat = useGlobalChatStore.getState();
	const bot = startBotRow(input.botId, deps.bots);
	chat.closeOverlay();
	if (input.botId === FLUX_BOT_ID || bot?.system === "flux") {
		chat.newConversation();
		const sessionId = useGlobalChatStore.getState().activeConversationId;
		if (hasMessage) chat.setDraft({ prompt, files, botId: null });
		deps.navigate(fluxChatRoute(sessionId));
		return;
	}
	if (!deps.inbox || !bot) {
		const botId = bot?.id ?? input.botId;
		if (hasMessage) chat.setDraft({ prompt, files, botId });
		deps.navigate(botMainChatRoute(botId));
		return;
	}
	const title = chatTitleOf(prompt, bot);
	const conversation = await deps.inbox.createConversation({
		kind: "direct",
		members: [bot.id],
		new_chat: true,
		...(title ? { title } : {}),
	});
	deps.onCreated?.(conversation);
	if (hasMessage)
		chat.setDraft({
			prompt,
			files,
			botId: bot.id,
			chatId: conversation.extra_chat ? conversation.id : null,
		});
	deps.navigate(botChatRoute(conversation.id));
}

/**
 * Starts a new 1:1 chat with an own bot from the start page: creates the chat, opens it on the
 * chat page and sends `prompt` as its first message. Flux starts a new local session instead.
 */
export function useStartBotChat(): (
	input: IStartBotChatInput,
) => Promise<void> {
	const inbox = useBackend().inboxState;
	const bots = useBots().data;
	const router = useClientRouter();
	const queryClient = useQueryClient();
	return useCallback(
		(input: IStartBotChatInput) =>
			startBotChat(
				{
					inbox,
					bots,
					navigate: (href) => router.push(href),
					onCreated: (conversation) =>
						storeConversation(queryClient, conversation),
				},
				input,
			),
		[bots, inbox, queryClient, router],
	);
}
