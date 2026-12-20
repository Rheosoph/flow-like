import {
	approvalOf,
	approvalResponseOf,
} from "@flow-like/flow-like-ui/components/bots-tab/approval-entry";
import type { BotPanelTab } from "@flow-like/flow-like-ui/components/bots-tab/bot-panel-tabs";
import {
	isSelfPrincipal,
	unreadOf,
} from "@flow-like/flow-like-ui/components/bots-tab/crew-model";
import {
	BOTS_ROUTE,
	CHAT_PAGE_ROUTE,
	DEFAULT_DOCK_SELECTION,
	dockRoute,
} from "@flow-like/flow-like-ui/components/bots-tab/dock-selection";
import { inboxMessageContent } from "@flow-like/flow-like-ui/components/bots-tab/fold-entries";
import type { IBackendState } from "@flow-like/flow-like-ui/state/backend-state";
import type {
	IBot,
	IBotTaskSummary,
	IBotTurn,
} from "@flow-like/flow-like-ui/state/backend-state/bot-state";
import type {
	IConversation,
	IInboxEntry,
} from "@flow-like/flow-like-ui/state/backend-state/inbox-state";
import type {
	NativeAction,
	NativeDispatchContext,
	NativePendingAction,
	NativeSnapshot,
	NativeSnapshotSection,
} from "./native-integration";
import type { NativeNotificationIcon } from "./native-notification-icons";

export interface NativeBotEntity {
	id: string;
	system?: "general" | "flux";
	title: string;
	subtitle?: string;
	local: boolean;
	encrypted: boolean;
	enabled: boolean;
	surfaces: string[];
	icon?: NativeNotificationIcon;
	action: NativeAction;
}
export type NativeSpeaker = "you" | "bot" | "other";
export interface NativeConversationMessage {
	id: string;
	from: NativeSpeaker;
	text: string;
	at: string;
}
export interface NativeConversation {
	id: string;
	botId?: string;
	title: string;
	kind: "direct" | "group";
	encrypted: boolean;
	unread: number;
	updatedAt?: string;
	muted?: true;
	/** Someone else's chat with one of your bots, which you only watch. */
	watching?: true;
	preview?: string;
	previewFrom?: NativeSpeaker;
	messages?: NativeConversationMessage[];
}
export type NativeConversationCache = Map<
	string,
	{ lastActivity: string; messages: NativeConversationMessage[] }
>;
export type NativeBotIconCache = Map<
	string,
	{ icon?: NativeNotificationIcon; fetchedAt: number }
>;
export interface NativeBotTask {
	id: string;
	botId: string;
	title: string;
	enabled: boolean;
	status?: string;
	action: NativeAction;
}
export interface NativeBotApproval {
	id: string;
	botId: string;
	conversationId: string;
	turnId: string;
	title: string;
	status: "waiting";
	action: NativeAction;
}
export interface NativeBotCatalog {
	bots: NativeBotEntity[];
	conversations: NativeConversation[];
	botTasks: NativeBotTask[];
	botApprovals: NativeBotApproval[];
	sections: NativeSnapshotSection[];
}

export function nativeBotTitle(bot: IBot): string {
	return (
		bot.name?.trim() ||
		(bot.system === "flux"
			? "Flux"
			: bot.system === "general"
				? "Assistant"
				: "Bot")
	);
}

export function nativeBotUrl(
	action: Pick<
		NativeAction,
		"botId" | "conversationId" | "taskId" | "approvalId"
	>,
): string {
	const query = new URLSearchParams();
	if (action.conversationId) query.set("conversation", action.conversationId);
	else if (action.botId) query.set("bot", action.botId);
	if (action.taskId) query.set("panel", "calendar" satisfies BotPanelTab);
	if (action.approvalId) query.set("approval", action.approvalId);
	return `${CHAT_PAGE_ROUTE}${query.size ? `?${query}` : ""}`;
}

/** Shared links name the chat page, and `/bots` from before chats moved there. */
export function isBotChatPathname(pathname: string): boolean {
	return pathname === CHAT_PAGE_ROUTE || pathname === BOTS_ROUTE;
}

const PREVIEW_LIMIT = 160;
const MESSAGE_LIMIT = 280;
const TRANSCRIPT_CONVERSATIONS = 6;
const TRANSCRIPT_MESSAGES = 4;
const AVATAR_BOTS = 8;
const AVATAR_MAX_AGE_MS = 30 * 60_000;
const APPROVAL_ANSWERS = {
	once: "Allowed once",
	always: "Always allowed",
	deny: "Denied",
} as const;

function oneLine(value: string, limit: number): string {
	const text = value.replace(/\s+/g, " ").trim();
	return text.length > limit ? `${text.slice(0, limit - 1).trimEnd()}…` : text;
}

function activityTime(conversation: IConversation): number {
	return Date.parse(conversation.last_activity_at) || 0;
}

function nativePreview(entry: IInboxEntry): string | undefined {
	if (entry.kind !== "message") return undefined;
	if (approvalOf(entry)) return "Waiting for your approval";
	const answer = approvalResponseOf(entry);
	if (answer) return APPROVAL_ANSWERS[answer.decision];
	const content = inboxMessageContent(entry);
	return content.kind === "text"
		? oneLine(content.text, PREVIEW_LIMIT) || undefined
		: undefined;
}

function nativeTranscript(
	entries: readonly IInboxEntry[],
	speaker: (senderId: string) => NativeSpeaker,
): NativeConversationMessage[] {
	const messages: NativeConversationMessage[] = [];
	for (const entry of entries) {
		if (messages.length >= TRANSCRIPT_MESSAGES) break;
		if (
			entry.kind !== "message" ||
			approvalOf(entry) ||
			approvalResponseOf(entry)
		)
			continue;
		const content = inboxMessageContent(entry);
		if (content.kind !== "text") continue;
		const text = oneLine(content.text, MESSAGE_LIMIT);
		if (text)
			messages.push({
				id: entry.message_id,
				from: speaker(entry.sender_id),
				text,
				at: entry.created_at,
			});
	}
	return messages.reverse();
}

/** In-memory inputs for one signed-in profile. Only the display catalog goes to native storage. */
export interface NativeCatalogReads {
	bots?: IBot[];
	conversations?: IConversation[];
	turns?: IBotTurn[];
	tasks?: Map<string, IBotTaskSummary[]>;
}

async function readTaskSummaries(backend: IBackendState, ids: string[]) {
	const tasks = new Map<string, IBotTaskSummary[]>();
	const state = backend.botState;
	if (!ids.length || !state) return tasks;
	if (state.listTaskSummaries) {
		try {
			return await state.listTaskSummaries(ids);
		} catch (error) {
			// Only older hubs need the per-bot API. A transient outage must not fan out.
			if ((error as { status?: number } | null)?.status !== 404) return tasks;
		}
	}
	for (let offset = 0; offset < ids.length; offset += 4) {
		await Promise.allSettled(
			ids.slice(offset, offset + 4).map(async (bot_id) => {
				const rows = (await state.listTasks?.(bot_id)) ?? [];
				tasks.set(
					bot_id,
					rows
						.filter((t) => t.kind !== "place" && t.kind !== "event")
						.map(({ id, title, enabled }) => ({ id, bot_id, title, enabled })),
				);
			}),
		);
	}
	return tasks;
}

/** Native surfaces cache display data only. Plain conversations publish a one-line preview and the last few bot-chat messages (the same text a push notification shows); encrypted conversations, instructions and attachments stay in the app. */
export async function loadNativeBotCatalog(
	backend: IBackendState,
	onTurnsRead?: (turns: readonly IBotTurn[]) => void,
	me?: string,
	transcripts?: NativeConversationCache,
	reads?: NativeCatalogReads,
): Promise<NativeBotCatalog> {
	const catalog: NativeBotCatalog = {
		bots: [],
		conversations: [],
		botTasks: [],
		botApprovals: [],
		sections: [],
	};
	const [botsRead, conversationsRead, turnsRead] = await Promise.allSettled([
		reads?.bots ?? backend.botState?.listBots() ?? Promise.resolve([]),
		reads?.conversations ??
			backend.inboxState?.listConversations() ??
			Promise.resolve([]),
		reads?.turns ??
			backend.botState?.getMobileStatus?.() ??
			backend.botState?.turns?.list() ??
			Promise.resolve([]),
	]);
	if (reads && botsRead.status === "fulfilled") reads.bots ??= botsRead.value;
	if (reads && conversationsRead.status === "fulfilled")
		reads.conversations ??= conversationsRead.value;
	if (turnsRead.status === "fulfilled") onTurnsRead?.(turnsRead.value);
	const bots =
		botsRead.status === "fulfilled" ? botsRead.value.slice(0, 100) : [];
	const conversations =
		conversationsRead.status === "fulfilled" ? conversationsRead.value : [];
	const names = new Map(bots.map((bot) => [bot.id, nativeBotTitle(bot)]));
	const turns =
		turnsRead.status === "fulfilled"
			? new Map(turnsRead.value.map((turn) => [turn.id, turn]))
			: undefined;
	catalog.bots = bots.map((bot) => ({
		id: bot.id,
		system: bot.system || undefined,
		title: nativeBotTitle(bot),
		local: bot.local === true,
		encrypted: bot.capabilities.includes("encryption"),
		enabled: true,
		surfaces: ["siri", "shortcuts", "widget", "share", "spotlight"],
		action: { kind: "open_bot", botId: bot.id },
	}));
	const speaker = (senderId: string): NativeSpeaker =>
		isSelfPrincipal(senderId, me)
			? "you"
			: names.has(senderId)
				? "bot"
				: "other";
	const recent = [...conversations]
		.sort((a, b) => activityTime(b) - activityTime(a))
		.slice(0, 50);
	catalog.conversations = recent.map((conversation): NativeConversation => {
		const plain = conversation.encryption === "plain";
		const preview =
			plain && conversation.last_entry
				? nativePreview(conversation.last_entry)
				: undefined;
		return {
			id: conversation.id,
			botId:
				conversation.kind === "direct"
					? conversation.members.find((member) => member.kind === "bot")
							?.principal_id
					: undefined,
			title:
				conversation.encryption === "e2e"
					? "Encrypted conversation"
					: conversation.title || "Conversation",
			kind: conversation.kind === "direct" ? "direct" : "group",
			encrypted: !plain,
			unread: Math.min(
				Math.max(Math.trunc(unreadOf(conversation)) || 0, 0),
				999,
			),
			updatedAt: conversation.last_activity_at || undefined,
			...(conversation.muted ? { muted: true as const } : {}),
			...(conversation.watching ? { watching: true as const } : {}),
			...(preview && conversation.last_entry
				? { preview, previewFrom: speaker(conversation.last_entry.sender_id) }
				: {}),
		};
	});
	if (conversationsRead.status === "fulfilled") {
		const listed = new Set(recent.map((conversation) => conversation.id));
		for (const id of transcripts?.keys() ?? [])
			if (!listed.has(id)) transcripts?.delete(id);
		const chats = catalog.conversations
			.filter(
				(chat) =>
					!chat.encrypted &&
					!chat.watching &&
					chat.kind === "direct" &&
					chat.botId !== undefined &&
					names.has(chat.botId),
			)
			.slice(0, TRANSCRIPT_CONVERSATIONS);
		const stale: NativeConversation[] = [];
		for (const chat of chats) {
			const cached = transcripts?.get(chat.id);
			if (cached && chat.updatedAt && cached.lastActivity === chat.updatedAt)
				chat.messages = cached.messages.length ? cached.messages : undefined;
			else stale.push(chat);
		}
		for (let offset = 0; offset < stale.length; offset += 4) {
			const batch = stale.slice(offset, offset + 4);
			const reads = await Promise.allSettled(
				batch.map(
					(chat) =>
						backend.inboxState?.listEntries(chat.id, { limit: 20 }) ??
						Promise.resolve({ entries: [] as IInboxEntry[] }),
				),
			);
			reads.forEach((result, index) => {
				const chat = batch[index];
				const cached = transcripts?.get(chat.id);
				if (result.status === "rejected") {
					if (cached?.messages.length) chat.messages = cached.messages;
					return;
				}
				const messages = nativeTranscript(result.value.entries, speaker);
				if (chat.updatedAt)
					transcripts?.set(chat.id, {
						lastActivity: chat.updatedAt,
						messages,
					});
				if (messages.length) chat.messages = messages;
			});
		}
	}
	let tasksAvailable = botsRead.status === "fulfilled";
	const scheduled = bots.filter(
		(bot) =>
			bot.capabilities.includes("scheduling") &&
			!bot.capabilities.includes("encryption"),
	);
	const pending = scheduled
		.filter((bot) => !reads?.tasks?.has(bot.id))
		.map((bot) => bot.id);
	const fresh = await readTaskSummaries(backend, pending);
	const tasks = new Map<string, IBotTaskSummary[]>();
	for (const bot of scheduled) {
		const rows = fresh.get(bot.id) ?? reads?.tasks?.get(bot.id);
		if (!rows) {
			tasksAvailable = false;
			continue;
		}
		tasks.set(bot.id, rows);
		for (const task of rows.slice(0, 20)) {
			catalog.botTasks.push({
				id: task.id,
				botId: bot.id,
				title: task.title || "Scheduled task",
				enabled: task.enabled,
				status: task.enabled ? "scheduled" : "paused",
				action: { kind: "run_bot_task", botId: bot.id, taskId: task.id },
			});
		}
	}
	if (reads) reads.tasks = tasks;
	let approvalsAvailable =
		conversationsRead.status === "fulfilled" &&
		turnsRead.status === "fulfilled";
	const plain = conversations
		.filter(
			(conversation) =>
				conversation.encryption === "plain" &&
				turns !== undefined &&
				[...turns.values()].some(
					(turn) =>
						turn.status === "waiting" &&
						(turn.conversation_id === conversation.id ||
							(conversation.kind === "direct" &&
								conversation.members.some(
									(member) =>
										member.kind === "bot" &&
										member.principal_id === turn.bot_id,
								))),
				) &&
				conversation.members.some(
					(member) => member.kind === "bot" && names.has(member.principal_id),
				),
		)
		.slice(0, 12);
	for (let offset = 0; offset < plain.length; offset += 4) {
		const batch = plain.slice(offset, offset + 4);
		const reads = await Promise.allSettled(
			batch.map(
				(conversation) =>
					backend.inboxState?.listEntries(conversation.id, { limit: 100 }) ??
					Promise.resolve({ entries: [] }),
			),
		);
		reads.forEach((result, index) => {
			if (result.status === "rejected") {
				approvalsAvailable = false;
				return;
			}
			const answered = new Set(
				result.value.entries
					.map(approvalResponseOf)
					.filter((item) => item !== undefined)
					.map((item) => item.approval_id),
			);
			for (const entry of result.value.entries) {
				const approval = approvalOf(entry);
				if (
					!approval ||
					approval.secret ||
					answered.has(approval.id) ||
					!names.has(entry.sender_id)
				)
					continue;
				const turn = turns?.get(approval.turn_id);
				if (
					!turn ||
					turn.status !== "waiting" ||
					turn.bot_id !== entry.sender_id ||
					turn.reply_message_id !== entry.message_id
				)
					continue;
				const updatedAt = Date.parse(turn.updated_at || entry.created_at);
				if (
					!Number.isFinite(updatedAt) ||
					updatedAt + 7 * 86_400_000 <= Date.now()
				)
					continue;
				catalog.botApprovals.push({
					id: approval.id,
					botId: entry.sender_id,
					conversationId: batch[index].id,
					turnId: approval.turn_id,
					title: `${names.get(entry.sender_id)} needs approval`,
					status: "waiting",
					action: {
						kind: "open_conversation",
						botId: entry.sender_id,
						conversationId: batch[index].id,
						turnId: approval.turn_id,
						approvalId: approval.id,
					},
				});
			}
		});
	}
	catalog.botTasks = catalog.botTasks.slice(0, 100);
	catalog.botApprovals = catalog.botApprovals.slice(0, 50);
	catalog.sections = [
		{
			kind: "bots",
			title: "Bots",
			state: botsRead.status === "fulfilled" ? "ready" : "unavailable",
			items: catalog.bots
				.slice(0, 12)
				.map((bot) => ({ id: bot.id, title: bot.title, action: bot.action })),
		},
		{
			kind: "bot_tasks",
			title: "Bot tasks",
			state: tasksAvailable ? "ready" : "unavailable",
			items: catalog.botTasks.slice(0, 12).map((task) => ({
				id: task.id,
				title: task.title,
				subtitle: names.get(task.botId),
				status: task.status,
				action: { kind: "open_bot", botId: task.botId, taskId: task.id },
			})),
		},
		{
			kind: "bot_approvals",
			title: "Bot approvals",
			state: approvalsAvailable ? "ready" : "unavailable",
			items: catalog.botApprovals.slice(0, 12).map((approval) => ({
				id: approval.id,
				title: approval.title,
				status: "waiting",
				action: approval.action,
			})),
		},
	];
	if (turnsRead.status === "fulfilled")
		catalog.sections = withNativeBotTurns(
			{ sections: catalog.sections, bots: catalog.bots } as NativeSnapshot,
			turnsRead.value,
		).sections;
	return catalog;
}

export function withNativeBotIcons(
	snapshot: NativeSnapshot,
	icons: NativeBotIconCache,
): NativeSnapshot {
	let changed = false;
	const bots = snapshot.bots?.map((bot) => {
		const icon = icons.get(bot.id)?.icon;
		if (!icon || bot.icon === icon) return bot;
		changed = true;
		return { ...bot, icon };
	});
	return changed ? { ...snapshot, bots } : snapshot;
}

/** Fetches bot pictures that are older than 30 minutes; returns whether the cache gained a different icon. Failures are silent. */
export async function refreshNativeBotIcons(
	backend: IBackendState,
	snapshot: NativeSnapshot,
	icons: NativeBotIconCache,
	resolve: (
		sources: { id: string; icon: string }[],
	) => Promise<Record<string, NativeNotificationIcon | undefined>>,
	now = Date.now(),
): Promise<boolean> {
	const state = backend.botState;
	const bots = snapshot.bots ?? [];
	for (const id of icons.keys())
		if (!bots.some((bot) => bot.id === id)) icons.delete(id);
	if (!state?.getAvatar) return false;
	const activity = new Map<string, number>();
	for (const conversation of snapshot.conversations ?? [])
		if (conversation.botId)
			activity.set(
				conversation.botId,
				Math.max(
					activity.get(conversation.botId) ?? 0,
					Date.parse(conversation.updatedAt ?? "") || 0,
				),
			);
	const due = bots
		.filter((bot) => !bot.local)
		.sort((a, b) => (activity.get(b.id) ?? 0) - (activity.get(a.id) ?? 0))
		.slice(0, AVATAR_BOTS)
		.filter(
			(bot) => now - (icons.get(bot.id)?.fetchedAt ?? 0) >= AVATAR_MAX_AGE_MS,
		);
	if (!due.length) return false;
	const reads = await Promise.allSettled(
		due.map((bot) => state.getAvatar?.(bot.id) ?? Promise.resolve(undefined)),
	);
	const sources: { id: string; icon: string }[] = [];
	reads.forEach((result, index) => {
		if (result.status !== "fulfilled") return;
		const url = result.value?.url;
		if (url) sources.push({ id: due[index].id, icon: url });
		else icons.set(due[index].id, { fetchedAt: now });
	});
	const resolved = sources.length ? await resolve(sources) : {};
	let changed = false;
	for (const source of sources) {
		const icon = resolved[source.id];
		if (!icon) continue;
		const previous = icons.get(source.id)?.icon;
		if (
			previous?.png !== icon.png ||
			previous?.text !== icon.text ||
			previous?.template !== icon.template
		)
			changed = true;
		icons.set(source.id, { icon, fetchedAt: now });
	}
	return changed;
}

export function withNativeBotTurns(
	snapshot: NativeSnapshot,
	turns: readonly IBotTurn[],
	authoritative = true,
): NativeSnapshot {
	const names = new Map(snapshot.bots?.map((bot) => [bot.id, bot.title]));
	const active = turns.filter(
		(turn) =>
			names.has(turn.bot_id) &&
			["queued", "running", "waiting"].includes(turn.status),
	);
	return {
		...snapshot,
		sections: snapshot.sections.map((section) =>
			section.kind !== "bot_tasks"
				? section
				: {
						...section,
						state: active.length > 0 ? "ready" : section.state,
						items: [
							...active.map((turn) => ({
								id: turn.id,
								title: names.get(turn.bot_id) || "Bot",
								status: turn.status,
								startedAt: turn.started_at || undefined,
								updatedAt: turn.updated_at || turn.started_at || undefined,
								live: true as const,
								action: {
									kind: "open_conversation" as const,
									botId: turn.bot_id,
									conversationId: turn.conversation_id,
									turnId: turn.id,
								},
							})),
							...section.items.filter(
								(item) =>
									!item.live ||
									(!authoritative &&
										!turns.some((turn) => turn.id === item.id)),
							),
						].slice(0, 20),
					},
		),
	};
}

export const NATIVE_BOT_ACTIONS = new Set([
	"open_bot",
	"ask_bot",
	"open_conversation",
	"run_bot_task",
	"respond_bot_approval",
	"capture_bot_voice",
	"capture_bot_document",
	"local_bot_summary",
	"private_bot_clipboard",
]);

function required(value: string | undefined, name: string): string {
	if (
		!value ||
		value.length > 512 ||
		[...value].some((character) => character.charCodeAt(0) < 32)
	)
		throw new Error(`This action is missing a valid ${name}.`);
	return value;
}

/** Re-resolve native references under the current account before using them. Cached items never grant access. */
export async function dispatchNativeBotAction(
	request: NativePendingAction,
	context: NativeDispatchContext,
): Promise<void> {
	const action = request.action;
	if (action.kind === "open_bot" && !action.botId && !action.conversationId) {
		context.navigate(dockRoute(DEFAULT_DOCK_SELECTION));
		return;
	}
	let conversation: IConversation | undefined;
	if (action.conversationId) {
		if (!context.backend.inboxState)
			throw new Error("Conversations are unavailable.");
		conversation = await context.backend.inboxState.getConversation(
			required(action.conversationId, "conversation"),
		);
		if (!context.isCurrent()) return;
		if (
			action.botId &&
			!conversation.members.some(
				(member) =>
					member.kind === "bot" && member.principal_id === action.botId,
			)
		)
			throw new Error("This bot is no longer in the conversation.");
	}
	if (action.kind === "open_conversation") {
		if (!conversation)
			throw new Error("This action is missing its conversation.");
		context.navigate(nativeBotUrl(action));
		return;
	}
	const botId = required(action.botId, "bot");
	const state = context.backend.botState;
	if (!state) throw new Error("Bots are unavailable.");
	const bot = await state.getBot(botId);
	if (!context.isCurrent()) return;
	if (action.kind === "open_bot") {
		context.navigate(nativeBotUrl(action));
		return;
	}
	if (action.kind === "respond_bot_approval") {
		if (action.decision !== "once" && action.decision !== "deny")
			throw new Error("Choose Allow once or Deny for this approval.");
		if (!state.answerApproval)
			throw new Error("Approval responses are unavailable.");
		await state.answerApproval(
			botId,
			required(action.turnId, "turn"),
			required(action.approvalId, "approval"),
			action.decision,
		);
		if (context.isCurrent()) {
			context.navigate(nativeBotUrl(action));
			await context.complete?.({
				status: "success",
				text: action.decision === "once" ? "Allowed once." : "Denied.",
			});
		}
		return;
	}
	let prompt = (action.prompt || action.text || "").trim();
	if (action.kind === "run_bot_task") {
		if (!bot.capabilities.includes("scheduling") || !state.listTasks)
			throw new Error("This bot cannot run scheduled tasks.");
		const task = (await state.listTasks(botId)).find(
			(task) => task.id === required(action.taskId, "task"),
		);
		if (!context.isCurrent()) return;
		if (!task || !task.enabled)
			throw new Error("This task was deleted or paused.");
		prompt = task.instruction;
	}
	if (
		["ask_bot", "run_bot_task"].includes(action.kind) &&
		request.responseMode !== "text" &&
		prompt &&
		!action.files?.length &&
		!action.voice &&
		!bot.capabilities.includes("encryption") &&
		(!conversation || conversation.encryption === "plain") &&
		context.backend.inboxState
	) {
		if (!prompt || prompt.length > 65_536)
			throw new Error("Provide a message no larger than 64 KiB.");
		conversation ??= await context.backend.inboxState.createConversation({
			kind: "direct",
			members: [botId],
			encryption: "plain",
		});
		if (!context.isCurrent()) return;
		await context.backend.inboxState.sendEntry(conversation.id, {
			message_id: request.id,
			kind: "message",
			envelope: {
				v: 1,
				enc: "none",
				body: { text: prompt, mentions: [botId] },
			},
		});
		if (context.isCurrent()) {
			context.navigate(
				nativeBotUrl({
					botId,
					conversationId:
						conversation.kind === "group" ? conversation.id : undefined,
				}),
			);
			await context.complete?.({ status: "success", text: "Message sent." });
		}
		return;
	}
	if (conversation?.kind === "group")
		throw new Error(
			"Open this conversation to attach files or send an encrypted reply.",
		);
	if (!context.bot) throw new Error("Open the bot in Flow Like to continue.");
	await context.bot(
		action.kind === "run_bot_task"
			? { ...action, kind: "ask_bot", prompt }
			: action,
	);
}

export function isNativeDeliveryRetryable(error: unknown): boolean {
	const message = error instanceof Error ? error.message : String(error);
	return /Network unavailable|Failed to fetch|NetworkError|network request failed|connection (?:reset|refused)|offline|timed out/i.test(
		message,
	);
}
