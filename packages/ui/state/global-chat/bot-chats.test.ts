// @vitest-environment happy-dom
import "fake-indexeddb/auto";
import { type Mock, beforeEach, describe, expect, test, vi } from "vitest";
import type { IBot } from "../backend-state/bot-state";
import type { IConversation, IInboxState } from "../backend-state/inbox-state";
import {
	CHAT_TITLE_MAX,
	type StartBotChatDeps,
	botChatRoute,
	botChatSessionId,
	botChatsOf,
	chatPageRoute,
	chatPageTargetOf,
	chatTitleOf,
	draftChatTarget,
	isChatPage,
	nextBotChat,
	ownChatBots,
	startBotChat,
} from "./bot-chats";
import { useGlobalChatStore } from "./global-chat-store";

const ME = "me";

function bot(id: string, over: Partial<IBot> = {}): IBot {
	return {
		id,
		system: null,
		owner_id: ME,
		capabilities: [],
		...over,
	} as IBot;
}

function direct(
	id: string,
	partner: string,
	over: Partial<IConversation> = {},
): IConversation {
	return {
		id,
		kind: "direct",
		title: null,
		encryption: "none",
		created_by: ME,
		created_at: "2026-12-01T00:00:00Z",
		last_activity_at: "2026-12-01T00:00:00Z",
		members: [
			{ principal_id: ME, kind: "user" },
			{ principal_id: partner, kind: "bot" },
		],
		unread_count: 0,
		last_entry: null,
		...over,
	} as IConversation;
}

const pip = bot("bot_pip");
const vault = bot("bot_vault", { capabilities: ["encryption"] });
const flux = bot("bot_flux", { system: "flux" });

function fakeInbox(extraChat = true) {
	const createConversation = vi.fn(
		async (input: { title?: string; members: string[] }) =>
			direct(extraChat ? "conv_new" : "conv_main", input.members[0] ?? "", {
				extra_chat: extraChat,
				title: input.title ?? null,
			}),
	);
	return {
		inbox: { createConversation } as unknown as IInboxState,
		createConversation,
	};
}

function deps(inbox: IInboxState | null): StartBotChatDeps & {
	navigate: Mock<(href: string) => void>;
	onCreated: Mock<(conversation: IConversation) => void>;
} {
	return {
		inbox,
		bots: [pip, vault, flux],
		navigate: vi.fn<(href: string) => void>(),
		onCreated: vi.fn<(conversation: IConversation) => void>(),
	};
}

beforeEach(() => {
	sessionStorage.clear();
	useGlobalChatStore.setState({
		activeConversationId: "flux-fresh",
		messages: [],
		draft: null,
		nativeDrafts: [],
		mode: "overlay",
	});
});

describe("starting a chat with an own bot", () => {
	test("creates a further chat named after the first line, opens it and hands it the message", async () => {
		const { inbox, createConversation } = fakeInbox();
		const start = deps(inbox);
		const file = new File(["x"], "notes.txt");
		let draftWhenOpened: unknown = null;
		start.navigate.mockImplementation(() => {
			draftWhenOpened = useGlobalChatStore.getState().draft;
		});

		await startBotChat(start, {
			botId: "bot_pip",
			prompt: "  Plan my trip to Lisbon\nwith a day in Sintra",
			files: [file],
		});

		expect(createConversation).toHaveBeenCalledWith({
			kind: "direct",
			members: ["bot_pip"],
			new_chat: true,
			title: "Plan my trip to Lisbon",
		});
		expect(start.onCreated).toHaveBeenCalledWith(
			expect.objectContaining({ id: "conv_new" }),
		);
		expect(start.navigate).toHaveBeenCalledWith("/chat?conversation=conv_new");
		expect(draftWhenOpened).toMatchObject({
			prompt: "Plan my trip to Lisbon\nwith a day in Sintra",
			files: [file],
			botId: "bot_pip",
			chatId: "conv_new",
		});
		expect(start.onCreated.mock.invocationCallOrder[0]).toBeLessThan(
			start.navigate.mock.invocationCallOrder[0],
		);
		expect(useGlobalChatStore.getState().mode).toBe("closed");
	});

	test("the bot's first chat is its main chat, which the draft names as such", async () => {
		const { inbox } = fakeInbox(false);
		const start = deps(inbox);
		await startBotChat(start, { botId: "bot_pip", prompt: "Hello" });
		expect(start.navigate).toHaveBeenCalledWith("/chat?conversation=conv_main");
		expect(
			draftChatTarget(useGlobalChatStore.getState().draft ?? { prompt: "" }),
		).toEqual({ botId: "bot_pip", chatId: null });
	});

	test("an end-to-end encrypted bot's chat gets no title the server could read", async () => {
		const { inbox, createConversation } = fakeInbox();
		await startBotChat(deps(inbox), {
			botId: "bot_vault",
			prompt: "My bank details",
		});
		expect(createConversation.mock.calls[0]?.[0]).not.toHaveProperty("title");
	});

	test("without a message the chat opens empty", async () => {
		const { inbox } = fakeInbox();
		const start = deps(inbox);
		await startBotChat(start, { botId: "bot_pip", prompt: "   " });
		expect(start.navigate).toHaveBeenCalledWith("/chat?conversation=conv_new");
		expect(useGlobalChatStore.getState().draft).toBeNull();
	});

	test("Flux starts a new session of its own instead of an inbox chat", async () => {
		const { inbox, createConversation } = fakeInbox();
		const start = deps(inbox);
		await startBotChat(start, { botId: "flux", prompt: "Build a CRM" });
		const state = useGlobalChatStore.getState();
		expect(createConversation).not.toHaveBeenCalled();
		expect(state.activeConversationId).not.toBe("flux-fresh");
		expect(start.navigate).toHaveBeenCalledWith(
			`/chat?bot=flux&session=${state.activeConversationId}`,
		);
		expect(state.draft).toMatchObject({ prompt: "Build a CRM", botId: null });
	});

	test("without an inbox the message goes to the bot's main chat", async () => {
		const start = deps(null);
		await startBotChat(start, { botId: "bot_pip", prompt: "Hi" });
		expect(start.navigate).toHaveBeenCalledWith("/chat?bot=bot_pip");
		expect(useGlobalChatStore.getState().draft).toMatchObject({
			botId: "bot_pip",
		});
	});
});

describe("a chat's title", () => {
	test("is the first line, cut to fit", () => {
		expect(chatTitleOf("Short\nmore", pip)).toBe("Short");
		const long = "a".repeat(CHAT_TITLE_MAX + 20);
		const title = chatTitleOf(long, pip) ?? "";
		expect(Array.from(title)).toHaveLength(CHAT_TITLE_MAX);
		expect(title.endsWith("…")).toBe(true);
		expect(chatTitleOf("a".repeat(CHAT_TITLE_MAX), pip)).toHaveLength(
			CHAT_TITLE_MAX,
		);
		expect(chatTitleOf("   ", pip)).toBeUndefined();
		expect(chatTitleOf("Secret", vault)).toBeUndefined();
		expect(chatTitleOf("Unknown bot", undefined)).toBeUndefined();
	});
});

describe("a person's chats with their own bots", () => {
	const own = ownChatBots(
		[pip, flux, bot("bot_anna", { owner_id: "anna" })],
		ME,
	);
	const conversations = [
		direct("pip_main", "bot_pip", { last_activity_at: "2026-12-01T00:00:00Z" }),
		direct("pip_trip", "bot_pip", {
			extra_chat: true,
			title: " Trip ",
			last_activity_at: "2026-12-03T00:00:00Z",
		}),
		direct("pip_tax", "bot_pip", {
			extra_chat: true,
			last_activity_at: "2026-12-02T00:00:00Z",
			pinned_at: "2026-12-04T00:00:00Z",
		}),
		direct("flux_dm", "bot_flux"),
		direct("anna_bot", "bot_anna"),
	];

	test("lists every chat with an own bot separately, pinned first, never Flux's or someone else's", () => {
		const chats = botChatsOf(conversations, own);
		expect(chats.map((chat) => chat.conversationId)).toEqual([
			"pip_tax",
			"pip_trip",
			"pip_main",
		]);
		expect(chats.map((chat) => [chat.main, chat.title])).toEqual([
			[false, null],
			[false, "Trip"],
			[true, null],
		]);
		expect(chats.map(botChatSessionId)).toEqual([
			"bot:bot_pip@pip_tax",
			"bot:bot_pip@pip_trip",
			"bot:bot_pip",
		]);
	});

	test("after one is deleted, the bot's newest other chat opens", () => {
		const chats = botChatsOf(conversations, own);
		expect(nextBotChat(chats, "bot_pip", "pip_trip")?.conversationId).toBe(
			"pip_tax",
		);
		expect(
			nextBotChat(
				chats.filter((chat) => chat.main),
				"bot_pip",
				"pip_main",
			),
		).toBeNull();
	});
});

describe("the chat page's address", () => {
	test("names a further chat by its conversation, a main chat by its bot, Flux by its session", () => {
		expect(chatPageTargetOf("bot:bot_pip@pip_trip")).toEqual({
			botId: "bot_pip",
			chatId: "pip_trip",
		});
		expect(chatPageRoute(chatPageTargetOf("bot:bot_pip@pip_trip"))).toBe(
			botChatRoute("pip_trip"),
		);
		expect(chatPageRoute(chatPageTargetOf("bot:bot_pip"))).toBe(
			"/chat?bot=bot_pip",
		);
		expect(chatPageRoute(chatPageTargetOf("flux-1"), "flux-1")).toBe(
			"/chat?bot=flux&session=flux-1",
		);
		expect(draftChatTarget({ botId: null, chatId: "ignored" })).toEqual({
			botId: null,
			chatId: null,
		});
	});

	test("only the chat page shows the global chat; the org chart doesn't", () => {
		expect(isChatPage("/chat")).toBe(true);
		expect(isChatPage("/chat/")).toBe(true);
		expect(isChatPage("/bots")).toBe(false);
		expect(isChatPage("/library")).toBe(false);
		expect(isChatPage(null)).toBe(false);
	});
});
