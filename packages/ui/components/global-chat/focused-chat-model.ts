import type { IConversation } from "../../state/backend-state/inbox-state";
import { ASSISTANT_BOT_ID } from "../../state/global-chat/global-chat-bots";
import type { CrewData } from "../bots-tab/crew-data";
import { directPartnerId } from "../bots-tab/crew-model";
import {
	type DockSelection,
	chatBotIdOf,
	parseDockSelection,
	resolveDockSelection,
	systemDockBot,
} from "../bots-tab/dock-selection";

/** The chat the focused page's URL names. */
export interface FocusedChatAddress {
	/** One of an own bot's chats, or any other conversation. */
	conversationId: string | null;
	/** Without a conversation: this bot's main chat (`flux` and `general` name the built-ins). */
	botId: string | null;
}

export interface FocusedBotTarget {
	kind: "bot";
	/** Null for Flux; `general` for the Assistant without an account row. */
	botId: string | null;
	/** The further chat (its inbox conversation); null is the bot's main chat. */
	chatId: string | null;
	selection: DockSelection;
}

/** What the focused page shows for its URL. */
export type FocusedChatTarget =
	| { kind: "loading" }
	| { kind: "failed" }
	| { kind: "unavailable" }
	| { kind: "conversation"; conversationId: string }
	| FocusedBotTarget;

export type FocusedCrew = Pick<
	CrewData,
	| "me"
	| "mode"
	| "restoring"
	| "bots"
	| "botsLoading"
	| "botsFailed"
	| "conversations"
>;

function botTarget(
	selection: DockSelection,
	botId: string | null,
	chatId: string | null = null,
): FocusedBotTarget {
	return { kind: "bot", botId, chatId, selection };
}

/**
 * A bot's chat waits for the bot list and a restoring session; a failed list is never answered as
 * some other bot.
 */
function waitForBots(crew: FocusedCrew): FocusedChatTarget | null {
	if (crew.botsLoading || crew.restoring) return { kind: "loading" };
	if (crew.botsFailed) return { kind: "failed" };
	return null;
}

/**
 * The chat the focused page shows: an own bot's chat (`?bot=` its main chat, `?conversation=` any
 * of its chats), Flux, or any other conversation, which shows as itself. `conversation` is the
 * fetched conversation: undefined while it loads, null when it is gone.
 */
export function focusedChatTarget(
	address: FocusedChatAddress,
	conversation: IConversation | null | undefined,
	crew: FocusedCrew,
): FocusedChatTarget {
	const params = new URLSearchParams();
	if (address.conversationId)
		params.set("conversation", address.conversationId);
	else if (address.botId) params.set("bot", address.botId);
	const known =
		conversation && !crew.conversations.some((c) => c.id === conversation.id)
			? [...crew.conversations, conversation]
			: crew.conversations;
	const selection = resolveDockSelection(
		parseDockSelection(params),
		crew.bots,
		known,
		crew.me,
	);
	switch (selection.type) {
		case "system": {
			if (selection.system === "flux") return botTarget(selection, null);
			const assistant = systemDockBot("general", crew.bots);
			if (assistant) return botTarget(selection, chatBotIdOf(assistant));
			return waitForBots(crew) ?? botTarget(selection, ASSISTANT_BOT_ID);
		}
		case "bot": {
			const bot = crew.bots?.find((item) => item.id === selection.botId);
			if (bot) return botTarget(selection, chatBotIdOf(bot));
			return waitForBots(crew) ?? { kind: "unavailable" };
		}
		case "chat":
			return botTarget(selection, selection.botId, selection.conversationId);
		case "conversation": {
			if (crew.mode === "guest" || conversation === null)
				return { kind: "unavailable" };
			if (conversation === undefined) return { kind: "loading" };
			const withBot =
				conversation.kind === "direct" &&
				conversation.members.some((member) => member.kind === "bot");
			if (withBot && (crew.botsLoading || crew.restoring))
				return { kind: "loading" };
			return { kind: "conversation", conversationId: selection.conversationId };
		}
	}
}

/** The inbox conversation a bot chat on the page is: the further chat, else the bot's main chat. */
export function focusedChatConversation(
	target: Pick<FocusedBotTarget, "botId" | "chatId">,
	crew: Pick<FocusedCrew, "me" | "conversations">,
	fetched: IConversation | null | undefined,
): IConversation | null {
	const { botId, chatId } = target;
	if (botId === null) return null;
	if (chatId) {
		return (
			crew.conversations.find((item) => item.id === chatId) ??
			(fetched?.id === chatId ? fetched : null)
		);
	}
	return (
		crew.conversations.find(
			(item) => !item.extra_chat && directPartnerId(item, crew.me) === botId,
		) ?? null
	);
}
