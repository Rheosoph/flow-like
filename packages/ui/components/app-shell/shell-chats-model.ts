import type { IBot } from "../../state/backend-state/bot-state";
import type { ITeamInvitation } from "../../state/backend-state/bot-team-state";
import type {
	IConversation,
	IInvitation,
} from "../../state/backend-state/inbox-state";
import { type IBotChat, botChatOf } from "../../state/global-chat/bot-chats";
import {
	conversationBotId,
	conversationChatId,
} from "../../state/global-chat/global-chat-bots";
import { botVisibilityKey } from "../bots-tab/bot-visibility-model";
import {
	directPartnerId,
	otherMemberIds,
	selectNeedsYou,
} from "../bots-tab/crew-model";
import type { BotAppearance } from "../bots/types";

/** `bot`: a chat with one of the reader's bots. `teamBot`: a direct chat with someone else's bot. */
export type ShellChatKind = "bot" | "teamBot" | "person" | "group";

/** What waits on the reader in a chat: a bot's approval card, or a run's live question. */
export type ShellChatNeed = "approval" | "question";

export type ShellChatFace =
	| { type: "bot"; appearance?: Partial<BotAppearance> }
	| { type: "identity"; subject: string }
	| { type: "room"; roomId: string; imageUrl: string | null };

/** One conversation of the reader as the sidebar lists it. */
export interface IShellChat {
	id: string;
	kind: ShellChatKind;
	title: string;
	face: ShellChatFace;
	lastActivityAt: string;
	unreadCount: number;
	pinnedAt: string | null;
	need: ShellChatNeed | null;
	/** Set for a chat with an own bot, whose actions stay the bot chat's. */
	botChat: IBotChat | null;
	conversation: IConversation;
}

export interface ShellChatsInput {
	conversations: readonly IConversation[];
	me: string | null;
	/** The reader's own bots, as `ownChatBots` lists them. */
	ownBots: ReadonlyMap<string, IBot>;
	/** Every bot of the reader's list, for telling their approval cards from other senders'. */
	botIds: ReadonlySet<string>;
	hiddenBots: ReadonlySet<string>;
	/** The conversation whose run waits for the reader's answer. */
	questionId: string | null;
	title: (conversation: IConversation) => string;
	/** A principal's name, for a message request nobody answered yet. */
	name: (principalId: string) => string;
	bot: (botId: string) => {
		name: string;
		appearance?: Partial<BotAppearance>;
	};
}

/** The most member names a group without a title is called by. */
const TITLE_NAMES = 3;

function activityTime(iso: string): number {
	const time = Date.parse(iso);
	return Number.isFinite(time) ? time : Number.NEGATIVE_INFINITY;
}

const byActivity = (a: IShellChat, b: IShellChat) =>
	activityTime(b.lastActivityAt) - activityTime(a.lastActivityAt);

/** The other side of a direct chat; a request nobody accepted yet has only a pending one. */
function directPartner(
	conversation: IConversation,
	me: string | null,
): { id: string; kind: string; pending: boolean } | null {
	const active = directPartnerId(conversation, me);
	if (active) {
		const member = conversation.members.find(
			(item) => item.principal_id === active,
		);
		return { id: active, kind: member?.kind ?? "user", pending: false };
	}
	const pending = conversation.pending?.[0];
	return pending
		? { id: pending.principal_id, kind: pending.kind, pending: true }
		: null;
}

function roomFace(conversation: IConversation): ShellChatFace {
	return {
		type: "room",
		roomId: conversation.id,
		imageUrl: conversation.image_url ?? null,
	};
}

function needOf(
	conversation: IConversation,
	input: ShellChatsInput,
	approvals: ReadonlySet<string>,
): ShellChatNeed | null {
	if (conversation.id === input.questionId) return "question";
	return approvals.has(conversation.id) ? "approval" : null;
}

/** A chat without its kind, title and face: what every kind shares. */
function baseOf(
	conversation: IConversation,
	need: ShellChatNeed | null,
): Omit<IShellChat, "kind" | "title" | "face" | "botChat"> {
	return {
		id: conversation.id,
		lastActivityAt: conversation.last_activity_at,
		unreadCount: conversation.unread_count,
		pinnedAt: conversation.pinned_at ?? null,
		need,
		conversation,
	};
}

function shellChatOf(
	conversation: IConversation,
	input: ShellChatsInput,
	approvals: ReadonlySet<string>,
): IShellChat | null {
	if (conversation.watching) return null;
	const need = needOf(conversation, input, approvals);
	const base = baseOf(conversation, need);
	const botChat = botChatOf(conversation, input.ownBots);
	if (botChat) {
		const row = input.ownBots.get(botChat.botId);
		if (row && !need && input.hiddenBots.has(botVisibilityKey(row)))
			return null;
		const bot = input.bot(botChat.botId);
		return {
			...base,
			kind: "bot",
			title: botChat.title ?? bot.name,
			face: { type: "bot", appearance: bot.appearance },
			botChat,
		};
	}
	if (conversation.kind === "group")
		return {
			...base,
			kind: "group",
			title: input.title(conversation),
			face: roomFace(conversation),
			botChat: null,
		};
	const partner = directPartner(conversation, input.me);
	return {
		...base,
		kind: partner?.kind === "bot" ? "teamBot" : "person",
		title: partner?.pending
			? input.name(partner.id)
			: input.title(conversation),
		face: partner
			? { type: "identity", subject: partner.id }
			: roomFace(conversation),
		botChat: null,
	};
}

/**
 * Every conversation of the reader, newest activity first: chats with their own bots (titled
 * with the bot's name until renamed), with other people's bots, with people, and groups.
 * Conversations they only watch are left out, as are the chats of bots the profile hides unless
 * something in them waits on the reader.
 */
export function buildShellChats(input: ShellChatsInput): IShellChat[] {
	const approvals = new Set(
		selectNeedsYou(input.conversations, {
			me: input.me,
			myBotIds: input.botIds,
		}).map((conversation) => conversation.id),
	);
	return input.conversations
		.flatMap((conversation) => {
			const chat = shellChatOf(conversation, input, approvals);
			return chat ? [chat] : [];
		})
		.sort(byActivity);
}

/**
 * The inbox conversation of a global chat session: a further chat's own id, or its bot's main
 * chat among `chats`. Null for Flux and for a bot without a main chat in the list.
 */
export function sessionConversationId(
	session: string | null,
	chats: readonly Pick<IBotChat, "botId" | "conversationId" | "main">[],
): string | null {
	if (!session) return null;
	const chatId = conversationChatId(session);
	if (chatId) return chatId;
	const botId = conversationBotId(session);
	if (!botId) return null;
	return (
		chats.find((chat) => chat.main && chat.botId === botId)?.conversationId ??
		null
	);
}

export type ShellChatGroupId = "needs" | "pinned" | "today" | "week" | "older";

export interface IShellChatGroup {
	id: ShellChatGroupId;
	chats: IShellChat[];
}

const GROUP_ORDER: readonly ShellChatGroupId[] = [
	"needs",
	"pinned",
	"today",
	"week",
	"older",
];
const DAY_MS = 86_400_000;

const byPinned = (a: IShellChat, b: IShellChat) =>
	(b.pinnedAt ?? "").localeCompare(a.pinnedAt ?? "");

/**
 * The list's groups, empty ones left out: what waits on the reader, pinned chats (newest pin
 * first), then by last activity: today, the six days before, older. A pinned chat that needs the
 * reader shows under Needs you until it is answered.
 */
export function groupShellChats(
	chats: readonly IShellChat[],
	now = new Date(),
): IShellChatGroup[] {
	const midnight = new Date(now);
	midnight.setHours(0, 0, 0, 0);
	const today = midnight.getTime();
	const week = today - 6 * DAY_MS;
	const groups: Record<ShellChatGroupId, IShellChat[]> = {
		needs: [],
		pinned: [],
		today: [],
		week: [],
		older: [],
	};
	for (const chat of chats) {
		if (chat.need) {
			groups.needs.push(chat);
			continue;
		}
		if (chat.pinnedAt) {
			groups.pinned.push(chat);
			continue;
		}
		const at = activityTime(chat.lastActivityAt);
		groups[at >= today ? "today" : at >= week ? "week" : "older"].push(chat);
	}
	groups.pinned.sort(byPinned);
	return GROUP_ORDER.filter((id) => groups[id].length > 0).map((id) => ({
		id,
		chats: groups[id],
	}));
}

/** The listed chat the chat page shows: its `conversation`, else the main chat of its `bot`. */
export function openShellChatId(
	chats: readonly IShellChat[],
	open: { conversation: string | null; bot: string | null },
): string | null {
	if (open.conversation) return open.conversation;
	if (!open.bot) return null;
	return (
		chats.find((chat) => chat.botChat?.main && chat.botChat.botId === open.bot)
			?.id ?? null
	);
}

/**
 * Who the list must name: each direct chat's other side, the first members of groups without
 * a title, and whoever invited the reader or asks for a chat.
 */
export function shellChatPrincipalIds(
	conversations: readonly IConversation[],
	me: string | null,
	invitations: readonly IInvitation[] = [],
	teamInvitations: readonly ITeamInvitation[] = [],
): string[] {
	const ids = new Set<string>();
	for (const conversation of conversations) {
		if (conversation.watching) continue;
		if (conversation.kind === "direct") {
			const partner = directPartner(conversation, me);
			if (partner) ids.add(partner.id);
			continue;
		}
		if (conversation.title?.trim()) continue;
		for (const id of otherMemberIds(conversation, me).slice(0, TITLE_NAMES))
			ids.add(id);
	}
	for (const invitation of invitations)
		if (invitation.invited_by) ids.add(invitation.invited_by);
	for (const invitation of teamInvitations) {
		if (invitation.invited_by) ids.add(invitation.invited_by);
		if (invitation.user_id) ids.add(invitation.user_id);
	}
	return [...ids];
}
