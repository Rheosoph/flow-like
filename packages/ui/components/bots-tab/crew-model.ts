import { type IBot, LOCAL_OWNER_ID } from "../../state/backend-state/bot-state";
import {
	type IConversation,
	type IInvitation,
	compareConversations,
} from "../../state/backend-state/inbox-state";
import { isApprovalCard } from "./approval-entry";

/**
 * `account`: signed in. `local`: signed out on a host that keeps bots on this device, so `local`
 * is you. `guest`: signed out anywhere else; only Assistant and Flux.
 */
export type CrewMode = "account" | "local" | "guest";

/** The reader: their account's sub, or `local`, who owns this device's bots and chats. */
export function isSelfPrincipal(
	principalId: string | null | undefined,
	me?: string | null,
): boolean {
	if (!principalId) return false;
	return principalId === me || principalId === LOCAL_OWNER_ID;
}

export function otherMemberIds(
	conversation: Pick<IConversation, "members">,
	me?: string | null,
): string[] {
	return conversation.members
		.map((member) => member.principal_id)
		.filter((id) => !isSelfPrincipal(id, me));
}

/** The one other principal of a direct conversation. */
export function directPartnerId(
	conversation: Pick<IConversation, "kind" | "members">,
	me?: string | null,
): string | undefined {
	if (conversation.kind !== "direct") return undefined;
	return otherMemberIds(conversation, me)[0];
}

export function isBotMember(
	conversation: Pick<IConversation, "members">,
	principalId: string,
	myBotIds: ReadonlySet<string>,
): boolean {
	return (
		myBotIds.has(principalId) ||
		conversation.members.some(
			(member) => member.principal_id === principalId && member.kind === "bot",
		)
	);
}

/** Active members including the reader, split into people and bots. */
export function conversationComposition(
	conversation: Pick<IConversation, "members">,
): { people: number; bots: number } {
	const bots = conversation.members.filter(
		(member) => member.kind === "bot",
	).length;
	return { people: conversation.members.length - bots, bots };
}

/** A direct conversation whose other side hasn't accepted your message request yet. */
export function awaitingAnswer(
	conversation: Pick<IConversation, "kind" | "pending">,
): boolean {
	return (
		conversation.kind === "direct" && (conversation.pending?.length ?? 0) > 0
	);
}

/** What a conversation adds to a badge: one the reader only watches adds nothing. */
export function unreadOf(
	conversation: Pick<IConversation, "unread_count" | "watching">,
): number {
	return conversation.watching ? 0 : conversation.unread_count;
}

/** What the nav badge counts: unread messages of person chats you are an active member of, not the ones you only watch. */
export function personUnreadTotal(
	conversations: readonly Pick<
		IConversation,
		"members" | "unread_count" | "local" | "watching"
	>[],
): number {
	return conversations
		.filter(
			(conversation) =>
				!conversation.local &&
				!conversation.watching &&
				conversation.members.filter((member) => member.kind === "user").length >
					1,
		)
		.reduce((total, conversation) => total + unreadOf(conversation), 0);
}

/**
 * Bot approvals waiting on the reader, whether read or unread. Ordinary unread replies stay in
 * Messages. Live questions come from the tool prompt; message text does not identify a question.
 * `openConversationId` and `openChatId` are on screen; `openBotId`'s main chat is.
 */
export function selectNeedsYou(
	conversations: readonly IConversation[],
	options: {
		me?: string | null;
		myBotIds: ReadonlySet<string>;
		openConversationId?: string | null;
		openChatId?: string | null;
		openBotId?: string | null;
	},
): IConversation[] {
	return conversations.filter((conversation) => {
		const sender = conversation.last_entry?.sender_id;
		return (
			isApprovalCard(conversation.last_entry) &&
			conversation.id !== options.openConversationId &&
			conversation.id !== options.openChatId &&
			(!options.openBotId ||
				conversation.extra_chat ||
				directPartnerId(conversation, options.me) !== options.openBotId) &&
			Boolean(sender) &&
			!isSelfPrincipal(sender, options.me) &&
			isBotMember(conversation, sender as string, options.myBotIds)
		);
	});
}

/** Whether a bot runs on a desktop or device of the account, whose presence the hub reports. */
export function hasBotsHostedElsewhere(
	bots: readonly IBot[] | undefined,
): boolean {
	return (
		bots?.some(
			(bot) => !bot.local && !bot.system && bot.location !== "server",
		) ?? false
	);
}

/** Everyone a crew view names: members, pending members, newest senders and inviters. */
export function crewPrincipalIds(
	conversations: readonly IConversation[],
	invitations: readonly IInvitation[] = [],
): string[] {
	return [
		...conversations.flatMap((conversation) => [
			...conversation.members.map((member) => member.principal_id),
			...(conversation.pending ?? []).map((member) => member.principal_id),
			...(conversation.last_entry ? [conversation.last_entry.sender_id] : []),
		]),
		...invitations.flatMap((invitation) =>
			invitation.invited_by ? [invitation.invited_by] : [],
		),
	];
}

/** The people, never you or a bot, of your conversations: the pickers' recent list. */
export function recentPeopleIds(
	conversations: readonly IConversation[],
	me?: string | null,
): string[] {
	return [
		...new Set(
			conversations.flatMap((conversation) =>
				conversation.members
					.filter(
						(member) =>
							member.kind === "user" &&
							!isSelfPrincipal(member.principal_id, me),
					)
					.map((member) => member.principal_id),
			),
		),
	];
}

export function splitConversations(conversations: readonly IConversation[]): {
	rooms: IConversation[];
	direct: IConversation[];
} {
	return {
		rooms: conversations.filter(
			(conversation) => conversation.kind === "group",
		),
		direct: conversations.filter(
			(conversation) => conversation.kind === "direct",
		),
	};
}

/** The direct conversation with `principalId`; with your own bot, its main chat. */
export function findDirectConversation(
	conversations: readonly IConversation[] | undefined,
	principalId: string,
	me?: string | null,
): IConversation | undefined {
	return conversations?.find(
		(conversation) =>
			!conversation.extra_chat &&
			directPartnerId(conversation, me) === principalId,
	);
}

function normalize(value: string): string {
	return value.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase();
}

/** Every word of the query appears in at least one field. */
export function matchesSearch(
	query: string,
	fields: readonly (string | null | undefined)[],
): boolean {
	const words = normalize(query).split(/\s+/).filter(Boolean);
	if (words.length === 0) return true;
	const haystack = normalize(fields.filter(Boolean).join(" "));
	return words.every((word) => haystack.includes(word));
}

export type CrewTranslate = (
	key: string,
	options: Record<string, unknown>,
) => string;

/** "2 things need you · 4 bots"; the bot count is left out while it is unknown. */
export function crewSummaryLine(
	t: CrewTranslate,
	counts: { needs: number; bots: number | null },
): string {
	const needs =
		counts.needs > 0
			? t("crew.summary.needsYou", {
					ns: "bots",
					count: counts.needs,
					defaultValue: "{{count}} things need you",
					defaultValue_one: "{{count}} thing needs you",
				})
			: t("crew.summary.nothingNeedsYou", {
					ns: "bots",
					defaultValue: "Nothing needs you",
				});
	if (counts.bots === null) return needs;
	const bots = t("crew.summary.bots", {
		ns: "bots",
		count: counts.bots,
		defaultValue: "{{count}} bots",
		defaultValue_one: "{{count}} bot",
	});
	return t("crew.summary.line", {
		ns: "bots",
		needs,
		bots,
		defaultValue: "{{needs}} · {{bots}}",
	});
}

export type ActivityTimeKind = "today" | "yesterday" | "week" | "older";

function startOfDay(date: Date): number {
	return new Date(
		date.getFullYear(),
		date.getMonth(),
		date.getDate(),
	).getTime();
}

/** Which way to print a timestamp in a list: a clock time today, a weekday this week, else a date. */
export function activityTimeKind(
	time: number,
	now: Date,
): ActivityTimeKind | null {
	if (!Number.isFinite(time)) return null;
	const days = Math.round(
		(startOfDay(now) - startOfDay(new Date(time))) / 86_400_000,
	);
	if (days <= 0) return "today";
	if (days === 1) return "yesterday";
	if (days < 7) return "week";
	return "older";
}

export type TimelineBucket = "pinned" | ActivityTimeKind;

const TIMELINE_ORDER: readonly TimelineBucket[] = [
	"pinned",
	"today",
	"yesterday",
	"week",
	"older",
];

export interface TimelineGroup {
	bucket: TimelineBucket;
	conversations: IConversation[];
}

/**
 * Conversations as a timeline: pinned ones first, then one group per day range of their newest
 * activity, newest first within each. Empty groups are left out.
 */
export function conversationTimeline(
	conversations: readonly IConversation[],
	now: Date,
): TimelineGroup[] {
	const groups = new Map<TimelineBucket, IConversation[]>();
	for (const conversation of [...conversations].sort(compareConversations)) {
		const bucket: TimelineBucket = conversation.pinned_at
			? "pinned"
			: (activityTimeKind(Date.parse(conversation.last_activity_at), now) ??
				"older");
		const group = groups.get(bucket);
		if (group) group.push(conversation);
		else groups.set(bucket, [conversation]);
	}
	return TIMELINE_ORDER.flatMap((bucket) => {
		const group = groups.get(bucket);
		return group ? [{ bucket, conversations: group }] : [];
	});
}

/**
 * The timeline with its older group folded: older conversations fill the list up to `minimum`
 * rows, and any that `keep` names (unread, open) stay. `hidden` counts what the fold leaves out.
 */
export function foldTimeline(
	groups: readonly TimelineGroup[],
	minimum: number,
	keep: (conversation: IConversation) => boolean,
): { groups: TimelineGroup[]; hidden: number } {
	const newer = groups
		.filter((group) => group.bucket !== "older")
		.reduce((count, group) => count + group.conversations.length, 0);
	const room = Math.max(0, minimum - newer);
	let hidden = 0;
	const folded = groups.map((group) => {
		if (group.bucket !== "older") return group;
		const shown = group.conversations.filter(
			(conversation, index) => index < room || keep(conversation),
		);
		hidden = group.conversations.length - shown.length;
		return { ...group, conversations: shown };
	});
	return { groups: folded, hidden };
}
