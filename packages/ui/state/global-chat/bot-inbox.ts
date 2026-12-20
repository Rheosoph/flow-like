import { joinContentText } from "../../components/interfaces/chat-default/inline-segments";
import {
	attachmentParts,
	conversationFileTooLarge,
	inBatches,
} from "../../lib/conversation-files";
import { IRole } from "../../lib/schema/llm/history";
import type {
	IInboxAttachmentPart,
	IInboxState,
} from "../backend-state/inbox-state";
import {
	type BotHistoryTarget,
	type LegacyMessage,
	botConversation,
	forgetBotConversation,
	importLegacyChat,
	loadAround,
	loadJumpList,
	loadLatest,
	loadOlder,
	sendInteractive,
	sendToHost,
	startNewTopic,
} from "./bot-history";
import { useBotHistoryStore } from "./bot-history-store";
import {
	ASSISTANT_BOT_ID,
	FLUX_BOT_ID,
	botConversationId,
	conversationBotId,
	conversationChatId,
	currentConversationId,
	isBotConversation,
} from "./global-chat-bots";
import { globalChatDb } from "./global-chat-db";
import { useGlobalChatStore } from "./global-chat-store";
import type { VoiceTranscript } from "./voice-turn";

let inbox: IInboxState | null = null;
/** Main chats by bot id, once resolved; a further chat names its inbox conversation itself. */
const targets = new Map<string, BotHistoryTarget>();
const resolving = new Map<string, Promise<BotHistoryTarget | null>>();

/** A deleted main chat resolves again when next opened, so the inbox can reopen it. */
export function forgetBotTarget(botId: string) {
	targets.delete(botId);
	resolving.delete(botId);
	forgetBotConversation(botId);
}

/** The inbox the bot chats read their history from; null until the backend is known. */
export function registerBotInbox(next: IInboxState | null) {
	if (inbox === next) return;
	inbox = next;
	targets.clear();
	resolving.clear();
	forgetBotConversation();
}

export function botInbox(): IInboxState | null {
	return inbox;
}

/**
 * Whether the bot's chat is kept in the inbox: every bot with a row, once the backend has one.
 * Flux and the Assistant without a row keep their saved sessions.
 */
export function botChatInInbox(botId: string): boolean {
	return inbox !== null && botId !== FLUX_BOT_ID && botId !== ASSISTANT_BOT_ID;
}

async function legacyMessages(botId: string): Promise<LegacyMessage[]> {
	const rows = await globalChatDb.messages
		.where("sessionId")
		.equals(botConversationId(botId))
		.toArray();
	return rows
		.filter(
			(row) =>
				row.inner.role === IRole.User || row.inner.role === IRole.Assistant,
		)
		.map((row) => ({
			id: row.id,
			role: row.inner.role === IRole.Assistant ? "assistant" : "user",
			text: joinContentText(row.inner.content),
			timestamp: row.timestamp,
		}));
}

async function resolve(botId: string): Promise<BotHistoryTarget | null> {
	const backend = inbox;
	if (!backend) return null;
	try {
		const conversationId = await botConversation(backend, botId);
		const target = { botId, conversationId };
		await importLegacyChat(backend, target, await legacyMessages(botId));
		if (inbox !== backend) return null;
		targets.set(botId, target);
		return target;
	} catch (error) {
		forgetBotConversation(botId);
		console.warn("[BotChat] %s's chat stays on this device:", botId, error);
		return null;
	}
}

/**
 * The bot's inbox conversation once its earlier chat has moved there; null where the bot has no
 * inbox (Flux, an Assistant without a row, a signed-out hub), so the chat keeps its saved sessions.
 */
export function resolveBotTarget(
	botId: string,
): Promise<BotHistoryTarget | null> {
	if (botId === FLUX_BOT_ID) return Promise.resolve(null);
	const known = targets.get(botId);
	if (known) return Promise.resolve(known);
	let pending = resolving.get(botId);
	if (!pending) {
		pending = resolve(botId).finally(() => resolving.delete(botId));
		resolving.set(botId, pending);
	}
	return pending;
}

/** A further chat's target: its session names the inbox conversation, which needs no resolving. */
function furtherChatTarget(
	botId: string,
	chatId: string,
): BotHistoryTarget | null {
	return botChatInInbox(botId) ? { botId, conversationId: chatId } : null;
}

/** The inbox target of a bot chat session that already reads its history from the inbox. */
export function activeBotTarget(
	conversationId: string,
): BotHistoryTarget | null {
	const botId = conversationBotId(conversationId);
	if (!botId) return null;
	const chatId = conversationChatId(conversationId);
	return chatId
		? furtherChatTarget(botId, chatId)
		: (targets.get(botId) ?? null);
}

/** The inbox target of any bot chat session: the main chat resolves, a further chat names its own. */
export function resolveChatTarget(
	conversationId: string,
): Promise<BotHistoryTarget | null> {
	const botId = conversationBotId(conversationId);
	if (!botId) return Promise.resolve(null);
	const chatId = conversationChatId(conversationId);
	return chatId
		? Promise.resolve(furtherChatTarget(botId, chatId))
		: resolveBotTarget(botId);
}

/**
 * The bot chat's inbox target, resolved now when nothing resolved it yet (the backend changed under
 * an open chat, or the first resolve failed). Await it before saving a message, or the message
 * stays on this device and the bot's later turns never see it.
 */
export async function ensureBotTarget(
	conversationId: string,
): Promise<BotHistoryTarget | null> {
	return activeBotTarget(conversationId) ?? resolveChatTarget(conversationId);
}

/**
 * The session of a bot chat: a session id names itself; a bot id names the bot's chat on screen
 * when one of its chats is, else its main chat.
 */
export function botChatSession(chat: string): string {
	if (isBotConversation(chat)) return chat;
	const active = currentConversationId(
		useGlobalChatStore.getState().activeConversationId,
	);
	return conversationBotId(active) === chat ? active : botConversationId(chat);
}

/** The message a run answers in the bot's inbox: the run stores its reply there as the bot. */
export interface InteractiveRef {
	conversationId: string;
	triggerMessageId: string;
	clientRunId: string;
}

/**
 * The files uploaded into the bot's conversation, as the message's attachment parts: they stay with
 * the message for the bot's later turns, its download links and the person's other devices. A file
 * too large to store, and every file when an upload is refused (an end-to-end encrypted chat takes
 * none), is read from this turn's upload only.
 */
async function storedParts(
	backend: IInboxState,
	conversationId: string,
	files: readonly File[],
): Promise<IInboxAttachmentPart[]> {
	const storable = files.filter((file) => !conversationFileTooLarge(file));
	if (storable.length === 0) return [];
	try {
		return attachmentParts(
			await inBatches(storable, (file) =>
				backend.uploadConversationFile(conversationId, file),
			),
		);
	} catch (error) {
		console.warn(
			"[BotChat] The attachments are kept for this turn only:",
			error,
		);
		return [];
	}
}

/**
 * Writes the user's message to the bot's inbox with the interactive mark, before the run starts, so
 * the turn exists and no host answers it too. Its files are uploaded into the conversation first.
 * Null where the chat has no inbox history or the write failed; the run then goes on without
 * storing anything.
 */
export async function sendInteractiveMessage(
	conversationId: string,
	message: { id: string; text: string },
	clientRunId: string,
	transcript?: VoiceTranscript,
	files: readonly File[] = [],
): Promise<InteractiveRef | null> {
	const target = await storeInInbox(
		conversationId,
		transcript ? [] : files,
		(backend, target, parts) =>
			sendInteractive(backend, target, {
				...message,
				clientRunId,
				transcript,
				parts,
			}),
	);
	return target
		? {
				conversationId: target.conversationId,
				triggerMessageId: message.id,
				clientRunId,
			}
		: null;
}

/**
 * Writes the user's message to the bot's inbox for the bot's own host to answer; its reply
 * arrives like any pushed entry. Returns the inbox conversation, null where the chat has no inbox
 * history or the write failed.
 */
export async function sendHostedMessage(
	conversationId: string,
	message: { id: string; text: string },
	files: readonly File[] = [],
): Promise<string | null> {
	const target = await storeInInbox(
		conversationId,
		files,
		(backend, target, parts) =>
			sendToHost(backend, target, { ...message, parts }),
	);
	return target?.conversationId ?? null;
}

async function storeInInbox(
	conversationId: string,
	files: readonly File[],
	write: (
		backend: IInboxState,
		target: BotHistoryTarget,
		parts: IInboxAttachmentPart[],
	) => Promise<unknown>,
): Promise<BotHistoryTarget | null> {
	const target = await ensureBotTarget(conversationId);
	const backend = inbox;
	if (!target || !backend) return null;
	try {
		const parts = await storedParts(backend, target.conversationId, files);
		await write(backend, target, parts);
		return target;
	} catch (error) {
		console.warn(
			"[BotChat] The message could not be stored in the inbox:",
			error,
		);
		return null;
	}
}

/** The desktop `global_chat` argument naming the message a run answers. */
export function desktopInteractiveArgs(
	ref: InteractiveRef | null,
): { interactive: InteractiveRef } | Record<string, never> {
	return ref ? { interactive: ref } : {};
}

/** The web request field naming the message a run answers. */
export function webInteractiveBody(ref: InteractiveRef | null):
	| {
			interactive: {
				conversation_id: string;
				trigger_message_id: string;
				client_run_id: string;
			};
	  }
	| Record<string, never> {
	return ref
		? {
				interactive: {
					conversation_id: ref.conversationId,
					trigger_message_id: ref.triggerMessageId,
					client_run_id: ref.clientRunId,
				},
			}
		: {};
}

/** The inbox target of a chat (a session id, or a bot id for its chat on screen) and its session. */
function liveTarget(
	chat: string,
): { target: BotHistoryTarget; sessionId: string } | null {
	if (!inbox) return null;
	const sessionId = botChatSession(chat);
	const target = activeBotTarget(sessionId);
	return target ? { target, sessionId } : null;
}

function chatIsBusy(conversationId: string): boolean {
	const state = useGlobalChatStore.getState();
	return state.activeConversationId !== conversationId || state.isStreaming;
}

/**
 * Puts the part of the chat's history around `seq` on screen; false while a reply streams or
 * another chat is open. `chat` is a session id, or a bot id for that bot's chat on screen.
 */
export async function jumpBotChat(chat: string, seq: number): Promise<boolean> {
	const live = liveTarget(chat);
	const backend = inbox;
	if (!live || !backend || chatIsBusy(live.sessionId)) return false;
	const page = await loadAround(backend, live.target, live.sessionId, seq);
	useBotHistoryStore.getState().show(live.sessionId, page, true);
	useGlobalChatStore.getState().loadConversation(live.sessionId, page.messages);
	return true;
}

/** Puts the newest messages of the chat's history back on screen. */
export async function showLatestBotChat(chat: string): Promise<boolean> {
	const live = liveTarget(chat);
	const backend = inbox;
	if (!live || !backend || chatIsBusy(live.sessionId)) return false;
	const page = await loadLatest(backend, live.target, live.sessionId);
	useBotHistoryStore.getState().show(live.sessionId, page, false);
	useGlobalChatStore.getState().loadConversation(live.sessionId, page.messages);
	return true;
}

/** Adds the page before the oldest message on screen; false at the start of the history. */
export async function showOlderBotChat(chat: string): Promise<boolean> {
	const live = liveTarget(chat);
	const backend = inbox;
	if (!live || !backend) return false;
	const { sessionId } = live;
	const olderTo = useBotHistoryStore.getState().views[sessionId]?.olderTo;
	if (olderTo == null || chatIsBusy(sessionId)) return false;
	const page = await loadOlder(backend, live.target, sessionId, olderTo);
	const shown = useGlobalChatStore.getState().messages;
	const known = new Set(shown.map((message) => message.id));
	useBotHistoryStore.getState().prepend(sessionId, page);
	useGlobalChatStore
		.getState()
		.loadConversation(sessionId, [
			...page.messages.filter((message) => !known.has(message.id)),
			...shown,
		]);
	return true;
}

/** The chat's summaries for the jump list; empty where it has no inbox history. */
export async function loadBotSegments(chat: string) {
	const live = liveTarget(chat);
	const backend = inbox;
	if (!live || !backend) return [];
	return loadJumpList(backend, live.target);
}

/** Writes a "New topic" marker into the chat's history; false where it has no inbox history. */
export async function startBotTopic(
	chat: string,
	title?: string,
): Promise<boolean> {
	const live = liveTarget(chat);
	const backend = inbox;
	if (!live || !backend) return false;
	const entry = await startNewTopic(backend, live.target, title);
	if (typeof entry.seq === "number") {
		useBotHistoryStore.getState().noteTopic(live.sessionId, {
			seq: entry.seq,
			title: title?.trim() || null,
			at: Date.parse(entry.created_at) || Date.now(),
		});
	}
	return true;
}

/** Whether the chat (a session id, or a bot id for its chat on screen) reads its history from the inbox. */
export function botHasInboxHistory(chat: string): boolean {
	return liveTarget(chat) !== null;
}
