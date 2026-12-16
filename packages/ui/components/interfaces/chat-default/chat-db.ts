import Dexie, { type EntityTable } from "dexie";
import type { IChatMessageError } from "../../../lib/flowpilot/chat-error";
import type { IChatUsageStat } from "../../../lib/llm/usage";
import type { IPointedAt } from "../../../lib/pointed-at";
import type { IHistoryMessage } from "../../../lib/schema/llm/history";
import { installRuntimeHistoryGuard } from "../../../lib/service-runtime/history-guard";
import type { IBotNoteRef } from "../../../state/backend-state/bot-state";
import type { IInboxFileHandle } from "../../../state/backend-state/inbox-state";
import type { IAgentDebugReport } from "../../../state/global-chat/agent-debug-report";
import type {
	ConversationApproval,
	ConversationNote,
} from "../../bots-tab/fold-entries";
import type { UserContextCardData } from "../../bots-tab/user-context-entry";
import type { FlowScriptWorkspaceCandidate } from "../../flowpilot/flowscript-workspace-candidates";
import type { BotExchangeView } from "../../global-chat/bot-exchange";
import type { ComputerPermissionNeed } from "../../global-chat/computer-permission";
import { finalizePlanSteps } from "./chat-event-fold";
import type { IChatMessageInteraction } from "./chat-message-interaction";

export type IAttachment =
	| string // Simple URL variant
	| {
			// Complex variant
			url: string;
			preview_text?: string;
			thumbnail_url?: string;
			name?: string;
			/** Nullable on the wire: `ComplexAttachment.size` is an `Option<u64>` that serialises as `null`. */
			size?: number | null;
			type?: string;
			anchor?: string;
			page?: number;
	  };

/**
 * An a2ui widget instance embedded in a chat message. `component` is the
 * self-contained `widgetInstance` component (with `inlineWidgetDef` and
 * `actionBindings`) produced by the backend Push Widget node, rendered inline
 * via A2UIRenderer.
 */
export interface IChatWidget {
	instance_id: string;
	widget_id: string;
	surface_id: string;
	component: Record<string, unknown>;
	/**
	 * Ordered a2ui update messages targeting this widget (raw wire payloads).
	 * Replayed over `component` at render time so element nodes work both
	 * before the push (attached by the backend) and after it (streamed live).
	 */
	updates?: unknown[];
	/**
	 * Originating run context, set when the widget is embedded outside its own
	 * app chat (e.g. the global chat calling an app's chat event). Widget
	 * actions execute against this board instead of the hosting chat's context.
	 */
	origin?: {
		appId: string;
		boardId?: string;
		eventId?: string;
	};
	/**
	 * Offset into the message text when this widget was first pushed (same contract as
	 * {@link IPlanStep.content_offset}). Frontend-only: stamped on first sight, frozen afterwards;
	 * widgets without one render after the text.
	 */
	content_offset?: number;
}

/** The conversation's main widget. A null widget explicitly clears the pane. */
export interface IChatMainWidget {
	widget: IChatWidget | null;
	/** Identifies an explicit node command separately from element updates and retransmits. */
	command_id?: string;
	title?: string;
	display?: "open" | "collapsed" | "maximized" | null;
	/** Frontend revision time; inherited copies retain it across concurrent turns. */
	updated_at?: number;
	/** Time of the explicit command, so late updates cannot revive an exchanged widget. */
	command_at?: number;
}

export type PlanStepStatus = "planned" | "progress" | "done" | "failed";

/** One planned slice of a workflow build, and whether it has reached the board yet. */
export interface IBuildLaneSegment {
	id: string;
	title: string;
	applied?: boolean;
}

/** A function the specialist could not build, committed with its interface but no logic. */
export interface IBuildLaneGap {
	function?: string;
	detail: string;
}

/**
 * A concurrent branch of one build. The data, page and workflow specialists own disjoint state and
 * run at the same time, so a flat list of rows misrepresents what is happening — this carries the
 * shape a lane needs to render as a real progress block instead of one truncated line.
 */
export interface IBuildLaneDetail {
	kind: "build_lane";
	lane: "data" | "page" | "workflow";
	/** What this lane is building: a route, a board name, the tables. */
	target?: string;
	segments?: IBuildLaneSegment[];
	segmentsApplied?: number;
	segmentsTotal?: number;
	/** Wall clock this lane earned by proving progress, in minutes. */
	earnedMinutes?: number;
	gaps?: IBuildLaneGap[];
}

export interface IToolActivityDetail {
	kind: "tool_activity";
	category:
		| "web"
		| "search"
		| "apps"
		| "files"
		| "database"
		| "workflow"
		| "terminal"
		| "tool";
	label: string;
	/** A command run on this device: shown as a collapsed terminal card. */
	terminal?: {
		command: string;
		exitCode?: number | null;
		output?: string;
		timedOut?: boolean;
	};
	/** An `ask_bot` call: shown as the exchange card between the two bots. */
	exchange?: BotExchangeView;
	/** A computer tool that needs a macOS permission: shown as the card that opens the dialog. */
	permission?: ComputerPermissionNeed;
	/** The app a tool acted on: rendered as an app reference, never as its raw id. */
	app?: {
		id: string;
		/** The name the model passed, shown until the app's metadata loads. */
		name?: string;
		eventId?: string;
		eventName?: string;
		eventType?: string;
		mcpTool?: string;
		runStatus?: string;
	};
	target?: string;
	query?: string;
	/** All queries issued by this tool call, retained across progress updates. */
	queries?: string[];
	method?: string;
	sources?: Array<{
		url: string;
		hostname: string;
		path?: string;
		title?: string;
		/** Removing query parameters can change the resource, so display it without a link. */
		linkable?: boolean;
	}>;
	outcome?: string;
}

export type IPlanStepDetail = IBuildLaneDetail | IToolActivityDetail;

export interface IPlanStep {
	id: string;
	title: string;
	description?: string;
	status: PlanStepStatus;
	reasoning?: string;
	timestamp?: number;
	startTime?: number;
	endTime?: number;
	/** Server-measured tool run time; preferred over endTime - startTime when present. */
	durationMs?: number;
	/** Server-measured wait from complete tool call to start of the run. */
	dispatchMs?: number;
	/**
	 * Structured payload for steps that deserve more than a title/description row. Optional and
	 * additive: producers that do not set it keep the plain row, and it survives persistence and the
	 * sub-step fold because both pass step objects through untouched.
	 */
	detail?: IPlanStepDetail;
	/**
	 * Offset into the message text at the moment this step started. Lets the renderer place the
	 * step inline between the text segments it interrupted; steps without an anchor render in the
	 * legacy grouped block above the text.
	 */
	content_offset?: number;
	/** Tool that produced this step. Drives the FlowPilot orb's activity state and tool labels. */
	toolName?: string;
}

export type {
	IChatUsageStat,
	ILLMUsageStats,
	IModelCallEntry,
} from "../../../lib/llm/usage";

/**
 * How one assistant turn was actually executed, stamped on the message while the run is alive.
 *
 * Nothing here is recoverable afterwards: the run record (which holds the pinned provider/model)
 * is deleted the moment the turn ends, `getGlobalChatTurnSelection` then silently falls back to
 * whatever the model picker currently shows, and `debug_report` is never even built outside dev.
 * A rating arrives minutes later, so without this field the answer to "which model produced this?"
 * is a guess. Kept flat and ids-only on purpose — it is rewritten on every ~1s checkpoint, and
 * desktop Dexie writes pay a steep serialization cost for nested values.
 */
export interface IChatRunContext {
	/** Payload version, so a stored rating stays readable when the shape grows. */
	schema: string;
	provider?: string;
	/** Raw picker model id. */
	model_id?: string;
	/**
	 * The Bit the host reported running the turn on (the bot's own model, not the picker's), set at
	 * the start of the run. Without a report (agent CLIs, older hosts) it is the id the picker handed
	 * the backend.
	 */
	effective_model_id?: string;
	/** Present only when the transport reports the model the backend actually selected. */
	backend_model_id?: string;
	reasoning_effort?: string;
	auto_mode?: boolean;
	memory_enabled?: boolean;
	/** Which FlowPilot surface started the turn. */
	surface?: string;
	/** Conversation scope: platform-wide, a board copilot, or the UI builder. */
	mode?: string;
	board_app_id?: string;
	board_id?: string;
	/** The user turn this reply answers. Steering commits later user messages, so a
	 * "previous message" scan can attribute the wrong prompt. */
	user_message_id?: string;
	attachment_count?: number;
	started_at_ms?: number;
	ended_at_ms?: number;
	duration_ms?: number;
	/** "ok" | "partial" | "error" | "timeout" — mirrors the debug report's outcome. */
	outcome?: string;
	terminal_code?: string;
	error?: string;
	steer_count?: number;
	resumed?: boolean;
}

/** A bot's approval request in its chat; the card answers it and shows the answer. */
export interface IMessageApproval extends ConversationApproval {
	botId: string;
}

export interface IReactionSummary {
	count: number;
	names: readonly string[];
}

/** What woke a bot, or one bot asking another, in the bot's chat. */
export interface IMessageNotice {
	note: ConversationNote;
	/** The bot whose chat shows it. */
	botId?: string;
}

export interface IMessage {
	/** A reply a host is still writing: it renders as a streaming bubble until the stored message replaces it. */
	live?: boolean;
	/** Set on a bot's approval card: the message renders as the card, not as text. */
	approval?: IMessageApproval;
	userContext?: UserContextCardData;
	/** Visible in the transcript; excluded from later model input and automatic references. */
	userContextDerived?: boolean;
	/** Id of the context request whose values the derived reply used. */
	userContextDerivedFrom?: string;
	/** Set on a line between messages: the message renders as a pill, without actions. */
	notice?: IMessageNotice;
	/** The bot note this reply was written with, from the bot's inbox. */
	note?: IBotNoteRef;
	/** The window or tab (bot notch) or the thing in Flow-Like (bot den) the person pointed the bot at. */
	pointedAt?: IPointedAt;
	id: string;
	/** Original response slot, shared by every message emitted in one run. */
	stream_root_id?: string;
	stream_root_timestamp?: number;
	/** Default reaction target: the sent message, or the original message for a reaction turn. */
	trigger_message_id?: string;
	/** Backend message identity used to route pushes and replay the run. */
	stream_message_id?: string;
	appId: string;
	sessionId: string;
	inner: IHistoryMessage;
	/** Bot whose workspace resolves relative file links in this message. */
	storageBotId?: string;
	/** Reply or reaction context, kept separately from the user's visible text. */
	interaction?: IChatMessageInteraction;
	files: IAttachment[];
	actions?: string[];
	tools?: string[];
	explicit_name?: string;
	/** Emoji reactions selected by the user in this chat. */
	reactions?: string[];
	/** Who reacted with each emoji, for chats with several people; absent in a 1:1 chat. */
	reactionSummary?: Record<string, IReactionSummary>;
	/** The text as written, when the shown content is a rendering of it (inline mentions, notes). */
	source_text?: string;
	/** Emoji reactions added by the workflow, independent of the user's choices. */
	workflowReactions?: string[];
	/** Applied workflow events, retained so replay cannot undo later reactions. */
	workflowReactionEventIds?: string[];
	rating?: number;
	ratingSettings?: {
		includeChatHistory?: boolean;
		comment?: string;
		canContact?: boolean;
	};
	timestamp: number;
	plan_steps?: IPlanStep[];
	/** Generated source for the global FlowPilot workspace. Display only; approval uses the native job. */
	flowscript_workspace?: FlowScriptWorkspaceCandidate;
	current_step_id?: string;
	usage_stats?: IChatUsageStat[];
	/** Apps this message acted on/referenced — rendered as clickable chips under the message. */
	app_refs?: string[];
	/** Persisted, bounded lifecycle report for debugging one complete agent turn. */
	debug_report?: IAgentDebugReport;
	/** How this assistant turn was executed. Global chat only; see {@link IChatRunContext}. */
	run_context?: IChatRunContext;
	/** Assistant run this user message steered, so its instruction stays before the answer. */
	steered_run_id?: string;
	/**
	 * Thinking level a user turn was sent with: `off`/`low`/`mid`/`high`, or an agent backend's
	 * native effort id. Absent when the provider chose (FlowPilot "Auto") or for older messages.
	 */
	thinking?: string;
	/** a2ui widgets embedded in this message (from the Push Widget node). */
	widgets?: IChatWidget[];
	/** Stored app widget documents too large to inline; loaded and shown after `widgets`. */
	widget_documents?: IInboxFileHandle[];
	/** `false`: the loaded `widget_documents` show read-only (another person's bot sent them). */
	widget_actions?: false;
	/** Latest main widget state at this turn; absent means this turn did not change it. */
	main_widget?: IChatMainWidget;
	/**
	 * Why this turn failed, classified. Set instead of writing an error sentence into the content so
	 * the failure renders as a card with its own recovery action — and so history never carries the
	 * apology back to the model.
	 */
	error?: IChatMessageError;
	/**
	 * Write revision, bumped by {@link putChatMessage}. Dexie liveQuery
	 * re-materializes every row on any table write; an unchanged rev lets the
	 * message list hand back the previously materialized object so settled
	 * messages keep a stable identity and memoized rows don't re-render per
	 * streamed save.
	 */
	rev?: number;
}

/**
 * Persisted shape of a chat message. The message travels as one JSON string: on the desktop every
 * stored value crosses the IndexedDB shim's structural encoder, which walks nested objects at
 * roughly 50-100x the cost of `JSON.stringify`, so a flat row with a string payload is the cheap
 * representation. The indexed columns stay real so range scans, `sortBy("timestamp")` and
 * age-based cleanup never touch the payload.
 */
export interface IMessageRow {
	id: string;
	sessionId: string;
	timestamp: number;
	rev?: number;
	payload: string;
	/** A visible pushed response whose execution has not settled yet. */
	streaming?: boolean;
}

export function encodeMessageRow(message: IMessage): IMessageRow {
	return {
		id: message.id,
		sessionId: message.sessionId,
		timestamp: message.timestamp,
		rev: message.rev,
		payload: JSON.stringify(message),
	};
}

/** Rows written before the payload column are the nested message itself; they re-encode on their next write. */
export function decodeMessageRow(row: IMessageRow | IMessage): IMessage {
	if (typeof (row as IMessageRow).payload !== "string") return row as IMessage;
	return JSON.parse((row as IMessageRow).payload) as IMessage;
}

function bumpRev(message: IMessage): IMessageRow {
	message.rev = (message.rev ?? 0) + 1;
	return encodeMessageRow(message);
}

/** Writes a settled message. Every writer here bumps {@link IMessage.rev} so identity caching stays truthful. */
export async function putChatMessage(
	message: IMessage,
	options?: { streaming?: boolean },
): Promise<void> {
	await chatDb.messages.put({
		...bumpRev(message),
		...(options?.streaming ? { streaming: true } : {}),
	});
}

/**
 * Checkpoint of a message still streaming. Drafts have their own table so the session's message
 * query is not re-run by every streaming save; a draft only matters if its stream never completes.
 */
export async function putChatDraft(message: IMessage): Promise<void> {
	await chatDb.drafts.put(bumpRev(message));
}

/** Saves one complete checkpoint so recovery keeps every message emitted so far. */
export async function putChatDrafts(
	messages: readonly IMessage[],
): Promise<void> {
	await chatDb.drafts.bulkPut(messages.map(bumpRev));
}

/**
 * Settles a streamed message: it lands in `messages` and every draft of the session goes in the
 * same transaction. A session runs at most one stream, so any draft left at this point — including
 * one written under an id a resumed subscriber never learned — is stale.
 */
export async function finalizeChatMessage(message: IMessage): Promise<void> {
	await finalizeChatMessages([message]);
}

/** Settles all messages in a run and removes its session's checkpoints atomically. */
export async function finalizeChatMessages(
	messages: readonly IMessage[],
): Promise<void> {
	const rows = messages.map(bumpRev);
	if (rows.length === 0) return;
	await chatDb.transaction("rw", chatDb.messages, chatDb.drafts, async () => {
		await chatDb.messages.bulkPut(rows);
		for (const sessionId of new Set(rows.map((row) => row.sessionId))) {
			await chatDb.drafts.where("sessionId").equals(sessionId).delete();
		}
	});
}

/** The session's in-flight message, if a streaming checkpoint has been written for it. */
export async function latestChatDraft(
	sessionId: string,
): Promise<IMessage | undefined> {
	const rows = await chatDb.drafts
		.where("sessionId")
		.equals(sessionId)
		.toArray();
	if (rows.length === 0) return undefined;
	const newest = rows.reduce((a, b) => (b.timestamp > a.timestamp ? b : a));
	return decodeMessageRow(newest);
}

/**
 * Promotes drafts left behind by a crash or reload mid-stream into settled messages. Only called
 * when the execution engine holds no stream for the session, so nothing is still writing them; a
 * draft whose message was already settled is dropped rather than rolled back over it.
 */
export async function promoteChatDrafts(sessionId: string): Promise<number> {
	const drafts = await chatDb.drafts
		.where("sessionId")
		.equals(sessionId)
		.toArray();
	if (drafts.length === 0) return 0;
	await chatDb.transaction("rw", chatDb.messages, chatDb.drafts, async () => {
		for (const row of drafts) {
			const saved = await chatDb.messages.get(row.id);
			if (!saved || saved.streaming) {
				const message = decodeMessageRow(row);
				finalizePlanSteps(message);
				await chatDb.messages.put(bumpRev(message));
			}
			await chatDb.drafts.delete(row.id);
		}
	});
	return drafts.length;
}

export interface ISession {
	id: string;
	appId: string;
	summarization: string;
	createdAt: number;
	updatedAt: number;
	/**
	 * Epoch millis the user pinned this conversation; absent means unpinned. A timestamp rather
	 * than a boolean because booleans are not valid IndexedDB keys.
	 */
	pinnedAt?: number;
}

export interface ILocalChatState {
	id: string;
	appId: string;
	eventId: string;
	sessionId: string;
	localState: Record<string, unknown>;
}

export interface IGlobalState {
	id: string;
	appId: string;
	eventId: string;
	globalState: Record<string, unknown>;
}

const chatDb = new Dexie("Chat-History") as Dexie & {
	sessions: EntityTable<ISession, "id">;
	messages: EntityTable<IMessageRow, "id">;
	drafts: EntityTable<IMessageRow, "id">;
	localStage: EntityTable<ILocalChatState, "id">;
	globalState: EntityTable<IGlobalState, "id">;
};
installRuntimeHistoryGuard(chatDb);

// Schema declaration:
chatDb.version(3).stores({
	sessions: "id, appId, updatedAt, [updatedAt+appId]",
	messages: "id, sessionId",
	localStage: "sessionId, appId, eventId, [sessionId+eventId], timestamp",
	globalState: "appId, eventId, [appId+eventId]",
});

chatDb.version(4).stores({
	sessions: "id, appId, updatedAt, [updatedAt+appId], pinnedAt",
	messages: "id, sessionId",
	localStage: "sessionId, appId, eventId, [sessionId+eventId], timestamp",
	globalState: "appId, eventId, [appId+eventId]",
});

chatDb.version(5).stores({
	sessions: "id, appId, updatedAt, [updatedAt+appId], pinnedAt",
	messages: "id, sessionId",
	drafts: "id, sessionId",
	localStage: "sessionId, appId, eventId, [sessionId+eventId], timestamp",
	globalState: "appId, eventId, [appId+eventId]",
});

export { chatDb };
