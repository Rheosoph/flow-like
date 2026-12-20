import { describe, expect, test } from "bun:test";
import type { IBot } from "../../state/backend-state/bot-state";
import type {
	IConversation,
	IConversationMember,
	IInboxEntry,
	IInvitation,
} from "../../state/backend-state/inbox-state";
import { ownChatBots } from "../../state/global-chat/bot-chats";
import { botConversationId } from "../../state/global-chat/global-chat-bots";
import {
	type IShellChat,
	type ShellChatsInput,
	buildShellChats,
	groupShellChats,
	openShellChatId,
	sessionConversationId,
	shellChatPrincipalIds,
} from "./shell-chats-model";

const ME = "mara";
const NOW = new Date("2026-12-19T15:00:00");

function bot(id: string, over: Partial<IBot> = {}): IBot {
	return { id, system: null, owner_id: ME, capabilities: [], ...over } as IBot;
}

function member(
	principal_id: string,
	kind: IConversationMember["kind"] = "user",
): IConversationMember {
	return { principal_id, kind, added_by: null, joined_at: "" };
}

function conversation(
	id: string,
	over: Partial<IConversation> = {},
): IConversation {
	return {
		id,
		kind: "direct",
		title: null,
		encryption: "none",
		created_by: ME,
		created_at: "2026-12-01T00:00:00Z",
		last_activity_at: "2026-12-19T10:00:00",
		members: [member(ME)],
		unread_count: 0,
		last_entry: null,
		...over,
	} as IConversation;
}

function approvalEntry(sender_id: string): IInboxEntry {
	return {
		id: `e_${sender_id}`,
		message_id: `m_${sender_id}`,
		conversation_id: "c",
		sender_id,
		kind: "message",
		envelope: {
			v: 1,
			enc: "none",
			body: {
				text: "Run git",
				approval: {
					id: "ap-1",
					turn_id: "t1",
					tool: "shell_run",
					summary: "Run git",
					scope: "command:git",
					args_hash: "h",
				},
			},
		},
		created_at: "2026-12-19T09:00:00Z",
		cursor: "1:e",
	};
}

const scout = bot("bot_scout");
const quill = bot("bot_quill");
const NAMES: Record<string, string> = {
	bot_scout: "Scout",
	bot_quill: "Quill",
	bot_ada: "Ada's helper",
	anna: "Anna",
	ben: "Ben",
	cleo: "Cleo",
	dan: "Dan",
};

function input(
	conversations: IConversation[],
	over: Partial<ShellChatsInput> = {},
): ShellChatsInput {
	const bots = [scout, quill];
	return {
		conversations,
		me: ME,
		ownBots: ownChatBots(bots, ME),
		botIds: new Set(bots.map((item) => item.id)),
		hiddenBots: new Set(),
		questionId: null,
		title: (item) => item.title?.trim() || `title:${item.id}`,
		name: (id) => NAMES[id] ?? id,
		bot: (id) => ({ name: NAMES[id] ?? id, appearance: { body: id } }),
		...over,
	} as ShellChatsInput;
}

const ids = (chats: readonly IShellChat[]) => chats.map((chat) => chat.id);

describe("buildShellChats", () => {
	test("lists every kind of conversation, newest activity first", () => {
		const chats = buildShellChats(
			input([
				conversation("own_main", {
					members: [member(ME), member("bot_scout", "bot")],
					last_activity_at: "2026-12-19T08:00:00",
				}),
				conversation("own_further", {
					members: [member(ME), member("bot_scout", "bot")],
					extra_chat: true,
					title: "Trip plan",
					last_activity_at: "2026-12-19T12:00:00",
				}),
				conversation("team_bot", {
					members: [member(ME), member("bot_ada", "bot")],
					last_activity_at: "2026-12-18T12:00:00",
				}),
				conversation("dm", {
					members: [member(ME), member("anna")],
					last_activity_at: "2026-12-19T11:00:00",
				}),
				conversation("room", {
					kind: "group",
					title: "Design",
					image_url: "https://img/room.png",
					members: [member(ME), member("anna"), member("bot_scout", "bot")],
					last_activity_at: "2026-12-17T12:00:00",
				}),
			]),
		);
		expect(ids(chats)).toEqual([
			"own_further",
			"dm",
			"own_main",
			"team_bot",
			"room",
		]);
		const [further, dm, main, teamBot, room] = chats;
		expect(further).toMatchObject({
			kind: "bot",
			title: "Trip plan",
			face: { type: "bot", appearance: { body: "bot_scout" } },
			botChat: { botId: "bot_scout", main: false },
		});
		expect(main).toMatchObject({
			kind: "bot",
			title: "Scout",
			botChat: { botId: "bot_scout", main: true },
		});
		expect(dm).toMatchObject({
			kind: "person",
			title: "title:dm",
			face: { type: "identity", subject: "anna" },
			botChat: null,
		});
		expect(teamBot).toMatchObject({
			kind: "teamBot",
			face: { type: "identity", subject: "bot_ada" },
		});
		expect(room).toMatchObject({
			kind: "group",
			title: "Design",
			face: { type: "room", roomId: "room", imageUrl: "https://img/room.png" },
		});
	});

	test("leaves out conversations the reader only watches", () => {
		const chats = buildShellChats(
			input([
				conversation("watched", {
					members: [member("someone"), member("bot_scout", "bot")],
					watching: true,
				}),
				conversation("mine", { members: [member(ME), member("anna")] }),
			]),
		);
		expect(ids(chats)).toEqual(["mine"]);
	});

	test("hides a hidden bot's chats unless something in them waits on the reader", () => {
		const chats = buildShellChats(
			input(
				[
					conversation("scout_quiet", {
						members: [member(ME), member("bot_scout", "bot")],
					}),
					conversation("scout_waiting", {
						members: [member(ME), member("bot_scout", "bot")],
						extra_chat: true,
						last_entry: approvalEntry("bot_scout"),
					}),
					conversation("quill", {
						members: [member(ME), member("bot_quill", "bot")],
					}),
				],
				{ hiddenBots: new Set(["bot_scout"]) },
			),
		);
		expect(ids(chats).sort()).toEqual(["quill", "scout_waiting"]);
	});

	test("marks bot approvals and the chat whose run asks a question", () => {
		const chats = buildShellChats(
			input(
				[
					conversation("approval", {
						members: [member(ME), member("bot_scout", "bot")],
						last_entry: approvalEntry("bot_scout"),
					}),
					conversation("asking", {
						members: [member(ME), member("bot_quill", "bot")],
					}),
					conversation("own_card", {
						members: [member(ME), member("anna")],
						last_entry: approvalEntry(ME),
					}),
				],
				{ questionId: "asking" },
			),
		);
		const need = Object.fromEntries(chats.map((chat) => [chat.id, chat.need]));
		expect(need).toEqual({
			approval: "approval",
			asking: "question",
			own_card: null,
		});
	});

	test("names a message request nobody answered yet after the person asked", () => {
		const [chat] = buildShellChats(
			input([
				conversation("request", {
					pending: [
						{
							principal_id: "ben",
							kind: "user",
							invited_by: ME,
							invited_at: null,
							status: "pending",
						},
					],
				}),
			]),
		);
		expect(chat).toMatchObject({
			kind: "person",
			title: "Ben",
			face: { type: "identity", subject: "ben" },
		});
	});

	test("a direct chat with nobody else shows the room face", () => {
		const [chat] = buildShellChats(input([conversation("alone")]));
		expect(chat.face).toEqual({
			type: "room",
			roomId: "alone",
			imageUrl: null,
		});
	});
});

function chat(id: string, over: Partial<IShellChat> = {}): IShellChat {
	return {
		id,
		kind: "person",
		title: id,
		face: { type: "identity", subject: id },
		lastActivityAt: "2026-12-19T10:00:00",
		unreadCount: 0,
		pinnedAt: null,
		need: null,
		botChat: null,
		conversation: conversation(id),
		...over,
	};
}

describe("groupShellChats", () => {
	test("needs, pinned by newest pin, then today, this week and older", () => {
		const groups = groupShellChats(
			[
				chat("today"),
				chat("waiting", { need: "approval", pinnedAt: "2026-12-10T00:00:00Z" }),
				chat("pin_old", { pinnedAt: "2026-12-01T00:00:00Z" }),
				chat("pin_new", {
					pinnedAt: "2026-12-12T00:00:00Z",
					lastActivityAt: "2026-11-01T00:00:00",
				}),
				chat("six_days", { lastActivityAt: "2026-12-13T09:00:00" }),
				chat("seven_days", { lastActivityAt: "2026-12-12T23:00:00" }),
				chat("question", { need: "question" }),
			],
			NOW,
		);
		expect(groups.map((group) => [group.id, ids(group.chats)])).toEqual([
			["needs", ["waiting", "question"]],
			["pinned", ["pin_new", "pin_old"]],
			["today", ["today"]],
			["week", ["six_days"]],
			["older", ["seven_days"]],
		]);
	});

	test("leaves empty groups out", () => {
		expect(groupShellChats([chat("a")], NOW).map((group) => group.id)).toEqual([
			"today",
		]);
		expect(groupShellChats([], NOW)).toEqual([]);
	});
});

describe("openShellChatId", () => {
	const main = chat("scout_main", {
		kind: "bot",
		botChat: {
			conversationId: "scout_main",
			botId: "bot_scout",
			title: null,
			main: true,
			lastActivityAt: "",
			unreadCount: 0,
			pinnedAt: null,
			lastEntry: null,
			local: false,
		},
	});

	test("prefers the open conversation, else the open bot's main chat", () => {
		expect(
			openShellChatId([main], { conversation: "dm", bot: "bot_scout" }),
		).toBe("dm");
		expect(
			openShellChatId([main], { conversation: null, bot: "bot_scout" }),
		).toBe("scout_main");
		expect(openShellChatId([main], { conversation: null, bot: "other" })).toBe(
			null,
		);
		expect(openShellChatId([main], { conversation: null, bot: null })).toBe(
			null,
		);
	});
});

describe("sessionConversationId", () => {
	const chats = [
		{ botId: "bot_scout", conversationId: "scout_main", main: true },
		{ botId: "bot_scout", conversationId: "scout_more", main: false },
	];

	test("maps a further chat to itself and a main chat to its bot's", () => {
		expect(
			sessionConversationId(
				botConversationId("bot_scout", "scout_more"),
				chats,
			),
		).toBe("scout_more");
		expect(sessionConversationId(botConversationId("bot_scout"), chats)).toBe(
			"scout_main",
		);
		expect(sessionConversationId(botConversationId("bot_quill"), chats)).toBe(
			null,
		);
		expect(sessionConversationId("flux-session", chats)).toBe(null);
		expect(sessionConversationId(null, chats)).toBe(null);
	});
});

describe("shellChatPrincipalIds", () => {
	test("names partners, untitled groups' first members and inviters", () => {
		const invitation = { invited_by: "dan" } as IInvitation;
		expect(
			shellChatPrincipalIds(
				[
					conversation("dm", { members: [member(ME), member("anna")] }),
					conversation("untitled", {
						kind: "group",
						members: [
							member(ME),
							member("ben"),
							member("cleo"),
							member("bot_scout", "bot"),
							member("eve"),
						],
					}),
					conversation("titled", {
						kind: "group",
						title: "Design",
						members: [member(ME), member("zed")],
					}),
					conversation("watched", {
						members: [member("yan"), member("bot_scout", "bot")],
						watching: true,
					}),
				],
				ME,
				[invitation],
				[
					{
						kind: "chat_request",
						team_id: "t",
						team_name: "T",
						org_name: "O",
						user_id: "fay",
						created_at: "",
					},
				],
			).sort(),
		).toEqual(["anna", "ben", "bot_scout", "cleo", "dan", "fay"]);
	});
});
