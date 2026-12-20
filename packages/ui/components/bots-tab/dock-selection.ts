import type { BotSystemKey, IBot } from "../../state/backend-state/bot-state";
import type { IConversation } from "../../state/backend-state/inbox-state";
import {
	ASSISTANT_BOT_ID,
	conversationBotId,
	conversationChatId,
	currentConversationId,
} from "../../state/global-chat/global-chat-bots";
import { type BotPanelPage, isBotPanelPage } from "./bot-panel-tabs";
import { directPartnerId, isSelfPrincipal } from "./crew-model";

/** The org chart; chats live on the chat page. */
export const BOTS_ROUTE = "/bots";

/** The chat page, which opens one conversation or one bot's main chat. */
export const CHAT_PAGE_ROUTE = "/chat";

/**
 * What the dock shows. `bot` is a bot's main chat; `chat` one of its further chats, opened by its
 * conversation like any other conversation (`?conversation=`) but answered through the bot's chat.
 */
export type DockSelection =
	| { type: "system"; system: BotSystemKey }
	| { type: "bot"; botId: string }
	| { type: "chat"; botId: string; conversationId: string }
	| { type: "conversation"; conversationId: string };

export const DEFAULT_DOCK_SELECTION: DockSelection = {
	type: "system",
	system: "general",
};

/** Data Studio's place in one workspace; it means nothing in another bot's. */
const WORKSPACE_VIEW_PARAMS = [
	"table",
	"view",
	"overlay",
	"scope",
	"forecast",
	"branch",
	"version",
	"tag",
	"page",
	"pageSize",
	"source",
] as const;

const SYSTEM_KEYS: readonly BotSystemKey[] = ["general", "flux"];

function isSystemKey(value: string): value is BotSystemKey {
	return (SYSTEM_KEYS as readonly string[]).includes(value);
}

interface SearchParamsLike {
	get(name: string): string | null;
}

/** Without either parameter the Assistant; `?bot=` takes a bot id or a built-in key, `?conversation=` an id. */
export function parseDockSelection(params: SearchParamsLike): DockSelection {
	const conversationId = params.get("conversation")?.trim();
	if (conversationId) return { type: "conversation", conversationId };
	const bot = params.get("bot")?.trim();
	if (!bot) return DEFAULT_DOCK_SELECTION;
	return isSystemKey(bot)
		? { type: "system", system: bot }
		: { type: "bot", botId: bot };
}

/** `?panel=` names the open page of the bot's overview panel; without it the panel is closed. */
export function parseDockPanel(params: SearchParamsLike): BotPanelPage | null {
	const panel = params.get("panel")?.trim() ?? "";
	return isBotPanelPage(panel) ? panel : null;
}

/**
 * The query string for a selection, keeping every parameter the dock doesn't own. Another bot
 * or conversation opens with its panel closed, without the last workspace's Data Studio place.
 */
export function dockSelectionQuery(
	selection: DockSelection,
	current: string | URLSearchParams,
): string {
	const params = new URLSearchParams(current);
	if (
		dockSelectionKey(parseDockSelection(params)) !== dockSelectionKey(selection)
	) {
		params.delete("panel");
		params.delete("session");
		for (const name of WORKSPACE_VIEW_PARAMS) params.delete(name);
	}
	params.delete("bot");
	params.delete("conversation");
	if (selection.type === "conversation" || selection.type === "chat") {
		params.set("conversation", selection.conversationId);
	} else if (selection.type === "bot") {
		params.set("bot", selection.botId);
	} else if (selection.system !== "general") {
		params.set("bot", selection.system);
	}
	return params.toString();
}

/** The query string with the selected bot's panel on `panel` (closed for `null`), keeping the rest. */
export function dockPanelQuery(
	panel: BotPanelPage | null,
	current: string | URLSearchParams,
): string {
	const params = new URLSearchParams(current);
	if (panel === null) params.delete("panel");
	else params.set("panel", panel);
	return params.toString();
}

/**
 * The row a built-in's dock shows: the account's own, else the one on this computer. A second one
 * (chatted with on this computer before signing in) opens as a bot of its own.
 */
export function systemDockBot(
	system: BotSystemKey,
	bots: readonly IBot[] | undefined,
): IBot | undefined {
	return (
		bots?.find((bot) => bot.system === system && !bot.local) ??
		bots?.find((bot) => bot.system === system)
	);
}

/** `?move=local` opens the review of bots that live only on this computer. */
export function isMoveRequested(params: SearchParamsLike): boolean {
	return params.get("move") === "local";
}

/** The query string without the move request, keeping every other parameter. */
export function withoutMoveRequest(current: string | URLSearchParams): string {
	const params = new URLSearchParams(current);
	params.delete("move");
	return params.toString();
}

/**
 * A built-in's dock opens by key or by its row's id; a second one of a kind opens by id. A 1:1 chat
 * with your own bot opens as that bot's chat: its main chat as the bot, a further chat as itself.
 */
export function resolveDockSelection(
	selection: DockSelection,
	bots: readonly IBot[] | undefined,
	conversations?: readonly IConversation[],
	me?: string | null,
): DockSelection {
	if (selection.type === "conversation") {
		const conversation = conversations?.find(
			(item) => item.id === selection.conversationId,
		);
		const bot = ownBotOfDirectConversation(conversation, bots, me);
		if (!bot) return selection;
		return conversation?.extra_chat
			? {
					type: "chat",
					botId: bot.id,
					conversationId: selection.conversationId,
				}
			: dockSelectionForBot(bot, bots);
	}
	if (selection.type !== "bot") return selection;
	const bot = bots?.find((item) => item.id === selection.botId);
	return bot ? dockSelectionForBot(bot, bots) : selection;
}

/**
 * The owner's bot on the other end of a direct conversation, which opens as that bot's chat. Flux's
 * chat shows its own sessions, not this conversation, so Flux's stays a conversation.
 */
export function ownBotOfDirectConversation(
	conversation: IConversation | undefined,
	bots: readonly IBot[] | undefined,
	me?: string | null,
): IBot | undefined {
	if (!conversation) return undefined;
	const partner = directPartnerId(conversation, me);
	if (!partner) return undefined;
	return bots?.find(
		(bot) =>
			bot.id === partner &&
			chatBotIdOf(bot) !== null &&
			(bot.local || isSelfPrincipal(bot.owner_id, me)),
	);
}

export function dockSelectionForBot(
	bot: Pick<IBot, "id" | "system">,
	bots: readonly IBot[] | undefined,
): DockSelection {
	if (!bot.system) return { type: "bot", botId: bot.id };
	const shown = systemDockBot(bot.system, bots);
	return !shown || shown.id === bot.id
		? { type: "system", system: bot.system }
		: { type: "bot", botId: bot.id };
}

/** Flux's row answers in Flux's conversations; every other row in its own. */
export function chatBotIdOf(bot: Pick<IBot, "id" | "system">): string | null {
	return bot.system === "flux" ? null : bot.id;
}

/**
 * The global chat bot a selection's dock answers with: null for Flux, the Assistant's row once the
 * list holds one (else `general`), a bot's own id. Undefined for a conversation, which has none.
 */
export function chatBotIdForSelection(
	selection: DockSelection,
	bots: readonly IBot[] | undefined,
): string | null | undefined {
	if (selection.type === "conversation") return undefined;
	if (selection.type === "bot" || selection.type === "chat") {
		const bot = bots?.find((item) => item.id === selection.botId);
		return bot ? chatBotIdOf(bot) : selection.botId;
	}
	if (selection.system === "flux") return null;
	const assistant = systemDockBot("general", bots);
	return assistant ? chatBotIdOf(assistant) : ASSISTANT_BOT_ID;
}

/** The entry whose chat a global chat bot answers in: Flux for `null`, else the bot's own. */
export function dockSelectionForChatBot(botId: string | null): DockSelection {
	if (botId === null) return { type: "system", system: "flux" };
	if (botId === ASSISTANT_BOT_ID) return DEFAULT_DOCK_SELECTION;
	return { type: "bot", botId };
}

/**
 * The entry that shows a global chat session: a bot's further chat opens by its conversation, its
 * main chat as the bot, every other session as Flux.
 */
export function dockSelectionForSession(sessionId: string): DockSelection {
	const current = currentConversationId(sessionId);
	const chatId = conversationChatId(current);
	const botId = conversationBotId(current);
	return chatId && botId
		? { type: "chat", botId, conversationId: chatId }
		: dockSelectionForChatBot(botId);
}

/** The chat page URL that opens a selection, with its panel on `panel` when one is given. */
export function dockRoute(
	selection: DockSelection,
	panel: BotPanelPage | null = null,
): string {
	const params = new URLSearchParams();
	if (selection.type === "conversation" || selection.type === "chat") {
		params.set("conversation", selection.conversationId);
	} else {
		params.set(
			"bot",
			selection.type === "bot" ? selection.botId : selection.system,
		);
	}
	if (panel) params.set("panel", panel);
	return `${CHAT_PAGE_ROUTE}?${params}`;
}

const LEGACY_CHAT_PARAMS = ["conversation", "bot", "panel", "voice", "session"];
const DOCK_OWN_PARAMS = ["conversation", "bot", "panel", "view"];

/**
 * Where an old `/bots` link with chat parameters now lands: the chat page, keeping every other
 * parameter. Null for the org chart's own addresses, including a move review.
 */
export function legacyChatRoute(params: URLSearchParams): string | null {
	if (isMoveRequested(params)) return null;
	if (!LEGACY_CHAT_PARAMS.some((name) => params.has(name))) return null;
	const rest = new URLSearchParams(params);
	for (const name of DOCK_OWN_PARAMS) rest.delete(name);
	const route = dockRoute(parseDockSelection(params), parseDockPanel(params));
	return rest.size ? `${route}&${rest}` : route;
}

/** The org chart URL that opens the review that moves bots to the account. */
export function dockMoveRoute(): string {
	return `${BOTS_ROUTE}?move=local`;
}

export function dockSelectionKey(selection: DockSelection): string {
	switch (selection.type) {
		case "system":
			return `system:${selection.system}`;
		case "bot":
			return `bot:${selection.botId}`;
		case "chat":
		case "conversation":
			return `conversation:${selection.conversationId}`;
	}
}
