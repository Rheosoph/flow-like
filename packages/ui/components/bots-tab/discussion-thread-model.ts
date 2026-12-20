import { isRecord } from "../../lib/response-shape";
import type {
	IInboxDiscussionGrant,
	IInboxDiscussionOutcome,
	IInboxDiscussionProposal,
} from "../../state/backend-state/inbox-state";

/** Bot turns a discussion may reach unless a person allowed more: 10 messages, 5 rounds. */
export const DEFAULT_DISCUSSION_HOPS = 9;
/** Bot turns the longest discussion a person may allow reaches: 40 messages, 20 rounds. */
export const MAX_DISCUSSION_HOPS = 39;
/** Questions a bot may ask the same bot for one request (core `MAX_EXCHANGE_ROUNDS`). */
export const MAX_EXCHANGE_ROUNDS = 5;
const MAX_OUTCOME_CHARS = 280;

function count(value: unknown, max: number): number | undefined {
	return typeof value === "number" &&
		Number.isInteger(value) &&
		value >= 1 &&
		value <= max
		? value
		: undefined;
}

/** A bot message's `hops`, when it is a positive whole number. */
export function readHops(value: unknown): number | undefined {
	return count(value, Number.MAX_SAFE_INTEGER);
}

/** A bot message's `discussion_hops`, when it is within what a discussion may reach. */
export function readDiscussionHops(value: unknown): number | undefined {
	return count(value, MAX_DISCUSSION_HOPS);
}

/** A bot message's `discussion_outcome`, when it is well formed. */
export function readDiscussionOutcome(
	value: unknown,
): IInboxDiscussionOutcome | undefined {
	if (
		!isRecord(value) ||
		typeof value.agreed !== "boolean" ||
		typeof value.summary !== "string"
	)
		return undefined;
	return {
		agreed: value.agreed,
		summary: value.summary.trim().slice(0, MAX_OUTCOME_CHARS),
	};
}

/** A bot's `ask_bot` question to another bot. */
export interface DiscussionAsk {
	/** Which of the asker's questions to that bot for one request it is, from 1. */
	round?: number;
}

/** A message's `ask`, with its round when that is a positive whole number. */
export function readAsk(value: unknown): DiscussionAsk | undefined {
	if (!isRecord(value)) return undefined;
	const round = readHops(value.round);
	return round ? { round } : {};
}

/** What the discussion fold reads from a room message. */
export interface DiscussionThreadMessage {
	id: string;
	senderId: string;
	time: number;
	replyTo?: string;
	mentions: readonly string[];
	hops?: number;
	ask?: DiscussionAsk;
	discussionHops?: number;
	discussionOutcome?: IInboxDiscussionOutcome;
	discussionProposal?: IInboxDiscussionProposal;
	discussion?: IInboxDiscussionGrant;
}

export type DiscussionStatus =
	| "agreed"
	| "disagreed"
	| "waiting_for_person"
	| "rounds_used"
	| "open";

/** One message of a discussion and where it stands. */
export interface DiscussionStep {
	id: string;
	senderId: string;
	/** 1-based: the opener is message 1. */
	index: number;
	/** 1-based: a round is one message from each of two bots. */
	round: number;
}

export interface RoomDiscussion {
	/** The opener's message id. */
	id: string;
	steps: readonly DiscussionStep[];
	/** In the order they first speak, then bots the opener handed the word to. */
	bots: readonly string[];
	messageLimit: number;
	rounds: number;
	status: DiscussionStatus;
	outcome?: IInboxDiscussionOutcome;
	/** Whose turn it is while the discussion is open. */
	next?: string;
	/** A message after the discussion's last one isn't part of it. */
	superseded: boolean;
	/** When the discussion's last message was sent. */
	lastAt: number;
}

interface Thread {
	opener: DiscussionThreadMessage;
	messages: DiscussionThreadMessage[];
	index: Map<string, number>;
	/** An `ask_bot` exchange: answers wake the asker at low hops again, so places count messages. */
	exchange: boolean;
}

function budgetOf(
	thread: Thread,
	byId: ReadonlyMap<string, DiscussionThreadMessage>,
): number {
	if (thread.exchange) return MAX_EXCHANGE_ROUNDS * 2 - 1;
	for (const message of [...thread.messages].reverse()) {
		if (message.discussionHops !== undefined) return message.discussionHops;
	}
	const grant = thread.opener.replyTo
		? byId.get(thread.opener.replyTo)?.discussion
		: undefined;
	return grant
		? Math.min(grant.rounds * 2 - 1, MAX_DISCUSSION_HOPS)
		: DEFAULT_DISCUSSION_HOPS;
}

function statusOf(
	last: DiscussionThreadMessage,
	lastIndex: number,
	messageLimit: number,
): DiscussionStatus {
	if (last.discussionOutcome)
		return last.discussionOutcome.agreed ? "agreed" : "disagreed";
	if (last.discussionProposal) return "waiting_for_person";
	return lastIndex >= messageLimit ? "rounds_used" : "open";
}

/** The bot a discussion's last message hands the word to: the one it answers, else one it names. */
function nextOf(
	last: DiscussionThreadMessage,
	bots: readonly string[],
	byId: ReadonlyMap<string, DiscussionThreadMessage>,
	isBot: (id: string) => boolean,
): string | undefined {
	const answered = last.replyTo ? byId.get(last.replyTo)?.senderId : undefined;
	if (answered && answered !== last.senderId && isBot(answered))
		return answered;
	return (
		last.mentions.find((id) => id !== last.senderId && isBot(id)) ??
		bots.find((id) => id !== last.senderId)
	);
}

function lastPlaceIn(thread: Thread): number {
	const last = thread.messages.at(-1);
	return (last && thread.index.get(last.id)) ?? 0;
}

/** A question's place in its exchange: its round's first message, else one after `after`. */
function questionIndex(ask: DiscussionAsk, after: number): number {
	return ask.round ? ask.round * 2 - 1 : after + 1;
}

/** Whether a question goes on with the pair's exchange: no round to tell, or a later round. */
function followsUp(exchange: Thread, ask: DiscussionAsk): boolean {
	return (
		ask.round === undefined || ask.round > Math.ceil(lastPlaceIn(exchange) / 2)
	);
}

/**
 * The discussions between bots in a room, oldest first. A bot's message that answers another bot's
 * message continues that bot's discussion, mention or not; an `ask_bot` question goes on with the
 * asker's exchange with that bot unless it is the first question of a new request; any other bot
 * message may open one, and does when another bot answers it or it names another bot. A room
 * message's place is its `hops` where it carries them, else one after the message it answers. In
 * an exchange a question's place follows from its round, an answer's from its question.
 */
export function roomDiscussions(
	messages: readonly DiscussionThreadMessage[],
	isBot: (id: string) => boolean,
): RoomDiscussion[] {
	const byId = new Map(messages.map((message) => [message.id, message]));
	const threadOf = new Map<string, Thread>();
	const exchanges = new Map<string, Thread>();
	const threads: Thread[] = [];
	const add = (
		thread: Thread,
		message: DiscussionThreadMessage,
		index: number,
	) => {
		thread.messages.push(message);
		thread.index.set(message.id, index);
		threadOf.set(message.id, thread);
	};
	for (const message of messages) {
		if (!isBot(message.senderId)) continue;
		const parent = message.replyTo ? byId.get(message.replyTo) : undefined;
		const continued =
			parent && parent.senderId !== message.senderId && isBot(parent.senderId)
				? threadOf.get(parent.id)
				: undefined;
		if (continued && parent) {
			const after = (continued.index.get(parent.id) ?? 0) + 1;
			add(
				continued,
				message,
				continued.exchange ? after : (message.hops ?? after),
			);
			continue;
		}
		const callee = message.ask
			? message.mentions.find((id) => id !== message.senderId && isBot(id))
			: undefined;
		const pair = callee && `${message.senderId}\u0000${callee}`;
		const ask = pair ? message.ask : undefined;
		const exchange = pair ? exchanges.get(pair) : undefined;
		if (exchange && ask && followsUp(exchange, ask)) {
			add(exchange, message, questionIndex(ask, lastPlaceIn(exchange)));
			continue;
		}
		const thread: Thread = {
			opener: message,
			messages: [],
			index: new Map(),
			exchange: Boolean(ask),
		};
		threads.push(thread);
		add(thread, message, ask ? questionIndex(ask, 0) : (message.hops ?? 1));
		if (pair && ask) exchanges.set(pair, thread);
	}
	const latest = messages.reduce(
		(time, message) => Math.max(time, message.time),
		Number.NEGATIVE_INFINITY,
	);
	return threads.flatMap((thread) => {
		const bots = [
			...new Set([
				...thread.messages.map((message) => message.senderId),
				...thread.opener.mentions.filter(isBot),
			]),
		];
		if (bots.length < 2) return [];
		const hops = budgetOf(thread, byId);
		const messageLimit = hops + 1;
		const steps = thread.messages.map((message) => {
			const index = thread.index.get(message.id) ?? 1;
			return {
				id: message.id,
				senderId: message.senderId,
				index,
				round: Math.ceil(index / 2),
			};
		});
		const last = thread.messages.at(-1) as DiscussionThreadMessage;
		const lastIndex = steps.at(-1)?.index ?? 1;
		const status = statusOf(last, lastIndex, messageLimit);
		return [
			{
				id: thread.opener.id,
				steps,
				bots,
				messageLimit,
				rounds: Math.ceil(messageLimit / 2),
				status,
				...(last.discussionOutcome ? { outcome: last.discussionOutcome } : {}),
				...(status === "open" ? { next: nextOf(last, bots, byId, isBot) } : {}),
				superseded: latest > last.time,
				lastAt: last.time,
			},
		];
	});
}

/** Where a message stands in its discussion. */
export interface DiscussionPlace {
	discussion: RoomDiscussion;
	step: DiscussionStep;
	opens: boolean;
	ends: boolean;
}

/** Each discussion message's place, by message id. */
export function discussionPlaces(
	discussions: readonly RoomDiscussion[],
): ReadonlyMap<string, DiscussionPlace> {
	const places = new Map<string, DiscussionPlace>();
	for (const discussion of discussions) {
		discussion.steps.forEach((step, at) => {
			places.set(step.id, {
				discussion,
				step,
				opens: at === 0,
				ends: at === discussion.steps.length - 1,
			});
		});
	}
	return places;
}
