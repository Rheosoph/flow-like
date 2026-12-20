"use client";

import { useTranslation } from "@flow-like/locales";
import { useMemo } from "react";
import { useBotLabels } from "../../hooks/use-bots";
import type { BotSystemKey } from "../../state/backend-state/bot-state";
import {
	CHAT_ROUTE,
	type IBotChat,
	botChatRoute,
} from "../../state/global-chat/bot-chats";
import { dockRoute } from "../bots-tab/dock-selection";
import {
	type GlobalChatBotView,
	describeChatBot,
	useChatBotList,
} from "../global-chat/use-global-chat-bot";

const SYSTEM_KEYS: readonly BotSystemKey[] = ["general", "flux"];

export function isSystemBotKey(key: string): key is BotSystemKey {
	return (SYSTEM_KEYS as readonly string[]).includes(key);
}

/** The bot id `describeChatBot` takes for a `pinned_bots` entry: Flux is null. */
export function pinKeyBotId(key: string): string | null {
	return key === "flux" ? null : key;
}

/** A bot's main chat on the chat page; `bot` is a bot id or a built-in key. */
export function botMainChatRoute(bot: string): string {
	return `${CHAT_ROUTE}?${new URLSearchParams({ bot })}`;
}

/**
 * Where a bot opens from the sidebar: its newest chat, else its main chat. Flux keeps its own
 * sessions on the Bots tab.
 */
export function botOpenRoute(
	key: string,
	newest: Pick<IBotChat, "conversationId"> | undefined,
): string {
	if (key === "flux") return dockRoute({ type: "system", system: "flux" });
	return newest ? botChatRoute(newest.conversationId) : botMainChatRoute(key);
}

/** Each bot's newest chat, by bot id. */
export function newestChatByBot(
	chats: readonly IBotChat[],
): ReadonlyMap<string, IBotChat> {
	const newest = new Map<string, IBotChat>();
	for (const chat of chats) {
		const current = newest.get(chat.botId);
		if (!current || chat.lastActivityAt > current.lastActivityAt)
			newest.set(chat.botId, chat);
	}
	return newest;
}

/** Names and looks of the caller's bots, as the chats show them. */
export function useShellBots(): {
	describe: (botId: string | null) => GlobalChatBotView;
} {
	const { t } = useTranslation("bots");
	const labels = useBotLabels();
	const bots = useChatBotList().data;
	const missingName = t("identity.bot", "Bot");
	return useMemo(
		() => ({
			describe: (botId: string | null) =>
				describeChatBot(botId, bots, labels, missingName),
		}),
		[bots, labels, missingName],
	);
}
