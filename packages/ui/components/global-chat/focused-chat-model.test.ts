import { describe, expect, test } from "bun:test";
import type { IBot } from "../../state/backend-state/bot-state";
import type { IConversation } from "../../state/backend-state/inbox-state";
import {
	type FocusedCrew,
	focusedChatConversation,
	focusedChatTarget,
} from "./focused-chat-model";

const ME = "me";

function bot(id: string, over: Partial<IBot> = {}): IBot {
	return { id, system: null, owner_id: ME, ...over } as IBot;
}

function direct(
	id: string,
	partner: string,
	over: Partial<IConversation> = {},
): IConversation {
	return {
		id,
		kind: "direct",
		members: [
			{ principal_id: ME, kind: "user" },
			{
				principal_id: partner,
				kind: partner.startsWith("bot") ? "bot" : "user",
			},
		],
		...over,
	} as IConversation;
}

const pip = bot("bot_pip");
const assistant = bot("bot_general", { system: "general" });
const flux = bot("bot_flux", { system: "flux" });
const pipMain = direct("pip_main", "bot_pip");
const pipTrip = direct("pip_trip", "bot_pip", { extra_chat: true });
const anna = direct("anna_dm", "anna");

function crew(over: Partial<FocusedCrew> = {}): FocusedCrew {
	return {
		me: ME,
		mode: "account",
		restoring: false,
		bots: [pip, assistant, flux],
		botsLoading: false,
		botsFailed: false,
		conversations: [pipMain, pipTrip, anna],
		...over,
	};
}

const at = (conversationId: string | null, botId: string | null = null) => ({
	conversationId,
	botId,
});

describe("the chat the focused page shows", () => {
	test("a further chat with an own bot opens as itself", () => {
		expect(focusedChatTarget(at("pip_trip"), pipTrip, crew())).toMatchObject({
			kind: "bot",
			botId: "bot_pip",
			chatId: "pip_trip",
		});
	});

	test("the bot's main chat opens as the bot, by conversation or by bot", () => {
		for (const target of [
			focusedChatTarget(at("pip_main"), pipMain, crew()),
			focusedChatTarget(at(null, "bot_pip"), null, crew()),
		]) {
			expect(target).toMatchObject({
				kind: "bot",
				botId: "bot_pip",
				chatId: null,
			});
		}
	});

	test("a further chat missing from the list still opens once fetched", () => {
		expect(
			focusedChatTarget(
				at("pip_trip"),
				pipTrip,
				crew({ conversations: [pipMain] }),
			),
		).toMatchObject({ kind: "bot", chatId: "pip_trip" });
	});

	test("built-ins: Flux answers in its own sessions, the Assistant by its row", () => {
		expect(focusedChatTarget(at(null, "flux"), null, crew())).toMatchObject({
			kind: "bot",
			botId: null,
			chatId: null,
		});
		expect(focusedChatTarget(at(null, "general"), null, crew())).toMatchObject({
			kind: "bot",
			botId: "bot_general",
		});
		expect(
			focusedChatTarget(at(null, "general"), null, crew({ bots: [] })),
		).toMatchObject({ kind: "bot", botId: "general" });
	});

	test("any other conversation shows as itself", () => {
		expect(focusedChatTarget(at("anna_dm"), anna, crew())).toEqual({
			kind: "conversation",
			conversationId: "anna_dm",
		});
	});

	test("waits for what it needs, and says when a chat is gone", () => {
		expect(focusedChatTarget(at("pip_trip"), undefined, crew())).toMatchObject({
			kind: "bot",
		});
		expect(focusedChatTarget(at("unknown"), undefined, crew())).toEqual({
			kind: "loading",
		});
		expect(
			focusedChatTarget(
				at("pip_trip"),
				pipTrip,
				crew({ bots: undefined, botsLoading: true, conversations: [] }),
			),
		).toEqual({ kind: "loading" });
		expect(
			focusedChatTarget(
				at(null, "bot_pip"),
				null,
				crew({ bots: undefined, botsFailed: true }),
			),
		).toEqual({ kind: "failed" });
		expect(focusedChatTarget(at("gone"), null, crew())).toEqual({
			kind: "unavailable",
		});
		expect(focusedChatTarget(at(null, "bot_gone"), null, crew())).toEqual({
			kind: "unavailable",
		});
	});

	test("waits while a stored session restores instead of guessing whose bot it is", () => {
		const restoring = crew({ me: null, restoring: true });
		expect(focusedChatTarget(at("pip_main"), pipMain, restoring)).toEqual({
			kind: "loading",
		});
		expect(focusedChatTarget(at(null, "bot_new"), null, restoring)).toEqual({
			kind: "loading",
		});
		expect(focusedChatTarget(at("anna_dm"), anna, restoring)).toEqual({
			kind: "conversation",
			conversationId: "anna_dm",
		});
	});
});

describe("the conversation behind a bot chat", () => {
	test("is the further chat itself, else the bot's main chat", () => {
		expect(
			focusedChatConversation(
				{ botId: "bot_pip", chatId: "pip_trip" },
				crew(),
				null,
			),
		).toBe(pipTrip);
		expect(
			focusedChatConversation({ botId: "bot_pip", chatId: null }, crew(), null),
		).toBe(pipMain);
		expect(
			focusedChatConversation({ botId: null, chatId: null }, crew(), null),
		).toBeNull();
	});
});
