"use client";

import { useTranslation } from "@flow-like/locales";
import { useMemo } from "react";
import { useBotLabels } from "../../hooks/use-bots";
import type { IAppPointedAt } from "../../lib/pointed-at";
import type { IBot } from "../../state/backend-state/bot-state";
import { ASSISTANT_BOT_ID } from "../../state/global-chat/global-chat-bots";
import { useGlobalChatStore } from "../../state/global-chat/global-chat-store";
import { switchGlobalChatBot } from "../../state/global-chat/global-chat-stream";
import type { BotAppearance } from "../bots/types";
import {
	describeChatBot,
	useChatBotList,
} from "../global-chat/use-global-chat-bot";

export interface AskBot {
	/** `general`, `flux` or the bot's id: what the palette remembers. */
	key: string;
	/** The global chat's name for it: null for Flux. */
	chatBotId: string | null;
	name: string;
	description: string;
	appearance: Partial<BotAppearance>;
	bot?: IBot;
}

const FLUX_KEY = "flux";

/** The Assistant and Flux always, then the person's own bots. */
export function useAskBots(): AskBot[] {
	const { t } = useTranslation();
	const { data: bots } = useChatBotList();
	const labels = useBotLabels();
	return useMemo(() => {
		const missing = t("palette.ask.unnamedBot", "Bot");
		const assistant = describeChatBot(ASSISTANT_BOT_ID, bots, labels, missing);
		const flux = describeChatBot(null, bots, labels, missing);
		const own = (bots ?? [])
			.filter((bot) => bot.system === null)
			.map((bot) => describeChatBot(bot.id, bots, labels, missing));
		return [
			{ key: ASSISTANT_BOT_ID, chatBotId: ASSISTANT_BOT_ID, ...assistant },
			{ key: FLUX_KEY, chatBotId: null, ...flux },
			...own.map((view) => ({
				key: view.botId ?? FLUX_KEY,
				chatBotId: view.botId,
				...view,
			})),
		];
	}, [bots, labels, t]);
}

/** Opens the bot's chat next to the work; a question is sent right away, with what it is about. */
export function askBot(
	bot: Pick<AskBot, "chatBotId">,
	prompt: string,
	pointedAt?: IAppPointedAt | null,
) {
	const chat = useGlobalChatStore.getState();
	const text = prompt.trim();
	if (text)
		chat.setDraft({
			prompt: text,
			botId: bot.chatBotId,
			...(pointedAt ? { pointedAt } : {}),
		});
	else void switchGlobalChatBot(bot.chatBotId);
	chat.openOverlay();
}
