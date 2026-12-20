import { createId } from "@paralleldrive/cuid2";
import { create } from "zustand";
import type {
	CanvasSettings,
	Surface,
	SurfaceComponent,
} from "../../components/a2ui/types";
import type { FlowScriptWorkspaceCandidate } from "../../components/flowpilot/flowscript-workspace-candidates";
import type { AIProvider } from "../../components/flowpilot/types";
import type {
	IAttachment,
	IChatMainWidget,
	IChatUsageStat,
	IChatWidget,
	IPlanStep,
} from "../../components/interfaces/chat-default/chat-db";
import type { IChatMessageInteraction } from "../../components/interfaces/chat-default/chat-message-interaction";
import { mergeChatWidgets } from "../../components/interfaces/chat-default/event-processor";
import { joinContentText } from "../../components/interfaces/chat-default/inline-segments";
import type { AskUserChoice, AskUserForm } from "../../lib/ask-user";
import { FLOWPILOT_DEBUG_ENABLED } from "../../lib/flowpilot-debug";
import { mergeUsageStats } from "../../lib/llm/usage";
import type { NativeActionRequest } from "../../lib/native-action-result";
import type { IAppPointedAt } from "../../lib/pointed-at";
import type { IInteractionRequest } from "../../lib/schema/interaction";
import {
	type AgentDebugReportMetadata,
	type IAgentDebugEvent,
	type IAgentDebugReport,
	beginAgentGenerationMetrics,
	clearAgentGenerationMetrics,
	createAgentDebugReport,
	finalizeAgentDebugReport,
	finalizeAgentGenerationMetrics,
	markAgentDebugReportInterrupted,
	recordAgentDebugEvent,
	recordAgentGenerationMetricEvent,
} from "./agent-debug-report";
import {
	addressedNow,
	botConversationId,
	conversationBotId,
	currentConversationId,
	isBotConversation,
	rememberMovedConversation,
} from "./global-chat-bots";
import type { IMessage } from "./global-chat-db";
import { preparingChatReplies } from "./global-chat-preparation";

/**
 * A checkpoint persisted mid-run carries a debug report frozen at `outcome: "running"`. When a
 * conversation is restored, that run is no longer driving this report: either it died with the
 * old window, or a resumed run finalizes a fresh report over the same message id. Mark it
 * interrupted so a dead run never keeps rendering as live.
 */
export function markRestoredMessageDebugReportStale(
	message: IMessage,
): IMessage {
	const report = message.debug_report;
	if (!report || report.outcome !== "running") return message;
	return { ...message, debug_report: markAgentDebugReportInterrupted(report) };
}

/** Id prefix marking plan steps that belong to a nested sub-agent run (e.g. flowpilot_board). */
export const SUB_STEP_PREFIX = "sub:";

/**
 * Upper bound on assistant turns streaming at once in a single conversation. Sends beyond it are
 * queued instead of rejected. The cap exists because every concurrent turn holds a CLI process
 * (agent backends) or a completion stream (Bits), and the transcript stops being readable past a
 * handful of live bubbles.
 */
export const MAX_CONCURRENT_GLOBAL_CHAT_RUNS = 4;

export type GlobalChatMode = "closed" | "overlay";

/** Session-scoped pointer to the active conversation, so reloads/navigation restore the transcript. */
export const LAST_CONVERSATION_KEY = "flow-like:global-chat:last-conversation";

/** Session-scoped pointer to Flux's own last conversation, so leaving a bot's chat returns to it. */
export const LAST_FLUX_CONVERSATION_KEY =
	"flow-like:global-chat:last-flux-conversation";

/** Point the reload restore, and for Flux the way back from a bot's chat, at a conversation. */
export function rememberGlobalChatConversation(conversationId: string) {
	try {
		sessionStorage.setItem(LAST_CONVERSATION_KEY, conversationId);
		if (!isBotConversation(conversationId)) {
			sessionStorage.setItem(LAST_FLUX_CONVERSATION_KEY, conversationId);
		}
	} catch {
		// restore pointers are best-effort
	}
}

export function readLastFluxConversation(): string | null {
	try {
		return sessionStorage.getItem(LAST_FLUX_CONVERSATION_KEY);
	} catch {
		return null;
	}
}

/** Session-scoped dock visibility, so a hard reload mid-response re-opens the overlay (and thus
 * re-mounts the chat surface that re-attaches to the live stream) instead of hiding it. */
const OVERLAY_MODE_KEY = "flow-like:global-chat:mode";
/** A user dismissal suppresses automatic re-opening for the rest of the current FlowPilot cycle.
 * It is cleared only after the user starts interacting with the full FlowPilot page again. */
const OVERLAY_AUTO_OPEN_DISMISSED_KEY =
	"flow-like:global-chat:auto-open-dismissed";

function persistOverlayMode(mode: GlobalChatMode) {
	try {
		sessionStorage.setItem(OVERLAY_MODE_KEY, mode);
	} catch {
		// persistence is best-effort
	}
}

/** The dock mode persisted before a reload, if any. Consumed once by the overlay on mount. */
export function readPersistedOverlayMode(): GlobalChatMode | null {
	try {
		const raw = sessionStorage.getItem(OVERLAY_MODE_KEY);
		return raw === "overlay" || raw === "closed" ? raw : null;
	} catch {
		return null;
	}
}

function persistOverlayAutoOpenDismissed(dismissed: boolean) {
	try {
		if (dismissed) {
			sessionStorage.setItem(OVERLAY_AUTO_OPEN_DISMISSED_KEY, "true");
		} else {
			sessionStorage.removeItem(OVERLAY_AUTO_OPEN_DISMISSED_KEY);
		}
	} catch {
		// persistence is best-effort
	}
}

function readPersistedOverlayAutoOpenDismissed() {
	try {
		return sessionStorage.getItem(OVERLAY_AUTO_OPEN_DISMISSED_KEY) === "true";
	} catch {
		return false;
	}
}

/** The provider, chat model, memory model and effort the user last explicitly chose. Remembered
 * across sessions and hydrated by useHydrateAgentSelection so every surface (hero,
 * Bots tab, overlay) opens on the same picks. Written only by the select* actions;
 * the plain setters stay non-persisting so a transient "keep a valid model"
 * fallback can never overwrite the remembered choice. */
export const AGENT_PROVIDER_KEY = "flowpilot.hero.provider";
export const AGENT_MODEL_KEY = "flowpilot.hero.model";
export const AGENT_MODEL_PROVIDER_KEY = "flowpilot.hero.model-provider";
export const AGENT_REASONING_KEY = "flowpilot.hero.reasoning-effort";
export const AGENT_EMBEDDING_MODEL_KEY = "flowpilot.memory.embedding-model";

function persistAgentPref(key: string, value: string) {
	try {
		if (typeof window !== "undefined") localStorage.setItem(key, value);
	} catch {
		// persistence is best-effort
	}
}

/**
 * Where an inline card renders: inside the reply that was streaming when it was added, at the
 * length of that reply's text then (an offset into `joinContentText`). Unanchored cards — and
 * cards whose reply is not in the transcript — render after the transcript.
 */
export interface InlineCardAnchor {
	messageId?: string;
	content_offset?: number;
}

export interface InlineAppChat extends InlineCardAnchor {
	id: string;
	appId: string;
	eventId: string;
	/** Display name of the app / chat event for the card header. */
	name: string;
}

export interface InlineAppPage extends InlineCardAnchor {
	id: string;
	appId: string;
	/** UI/page event to open. Optional — the use surface falls back to the app's default page. */
	eventId?: string;
	/** Display name of the app / page for the card header. */
	name: string;
	/** Closed by the user: the page is unloaded, its card stays in the reply to open it again. */
	closed?: boolean;
}

export interface InlineAppSurface extends InlineCardAnchor {
	id: string;
	appId: string;
	/** Display name of the app / chat that pushed the UI, for the card header. */
	name: string;
	/** Surfaces the app pushed during a headless `call_app_chat` run, captured for display only. */
	surfaces: Surface[];
}

export interface GlobalChatDraft {
	interaction?: IChatMessageInteraction;
	reactionAccepted?: boolean;
	/** Native input can wait for model readiness; never deliver it under a different account. */
	nativeScope?: string;
	nativeRequest?: NativeActionRequest;
	prompt: string;
	/** Backend-prefixed model id (e.g. "github-copilot:…", "codex:…") or a raw Bits id. */
	modelId?: string;
	/** Raw browser files captured on the landing bar, forwarded to the first Bots tab send. */
	files?: File[];
	/** The chat bot it is written to, as the dock names it; unset (FlowPilot entry points) is Flux. */
	botId?: string | null;
	/** The bot's further chat (its inbox conversation) it is written to; unset is the bot's main chat. */
	chatId?: string | null;
	/** What the person dragged the bot onto: carried by this one message only. */
	pointedAt?: IAppPointedAt;
}

/** Provider-neutral model configuration captured once when a global assistant turn starts. */
export interface GlobalChatAgentSelection {
	readonly provider: AIProvider;
	/** Raw (un-prefixed) picker model id. */
	readonly selectedModelId: string;
	/** Provider-specific reasoning effort ("" = provider/model default). */
	readonly reasoningEffort: string;
}

/** Immutable owner-tagged selection used by every specialist spawned during one global turn. */
export interface GlobalChatTurnSelection extends GlobalChatAgentSelection {
	readonly runId: string;
}

/** Lifecycle of one assistant turn. `cancelling` is the window between the user pressing stop and
 * the transport actually tearing the run down — the bubble stays rendered but stops accepting new
 * steering. */
export type GlobalChatRunStatus = "streaming" | "cancelling";

/** One user instruction pushed into an already-running turn. */
export interface GlobalChatSteer {
	id: string;
	content: string;
	/** `pending` until the backend confirms the run accepted it; `failed` keeps the text visible. */
	status: "pending" | "delivered" | "failed";
	createdAt: number;
	/** Failure reason, rendered on the steer chip so a dropped instruction is never silent. */
	error?: string;
}

/**
 * One in-flight assistant turn. Everything a run streams — its message, the buffers nested
 * sub-agents publish into, its debug report — hangs off this record rather than a store singleton,
 * so N turns can stream side by side without cross-contaminating each other's steps, widgets,
 * usage, or attachments.
 */
export interface GlobalChatRun {
	runId: string;
	/** Also names the run's bot (`bot:<id>`; anything else is Flux), which a later switch can't change. */
	conversationId: string;
	status: GlobalChatRunStatus;
	startedAt: number;
	/** First line of the prompt that started the turn — labels its stop/steer controls. */
	label: string;
	/** Files attached to the owning user turn, snapshotted before concurrent runs can advance chat. */
	sourceAttachments: IAttachment[];
	selection: GlobalChatTurnSelection;
	/** The assistant reply being streamed into. Its id always equals `runId`. */
	message: IMessage | null;
	/** Last complete source snapshot, preserved while the parent stream replaces its message. */
	flowscriptWorkspace?: FlowScriptWorkspaceCandidate;
	subPlanSteps: IPlanStep[];
	subAttachments: IAttachment[];
	subUsageStats: IChatUsageStat[];
	subWidgets: IChatWidget[];
	subMainWidget?: IChatMainWidget;
	pendingAppRefs: string[];
	debugReport: IAgentDebugReport | null;
	steers: GlobalChatSteer[];
	/** Transport-level teardown (the web SSE AbortController). Desktop cancels via the Rust
	 * registry instead, so this stays undefined there. */
	abort?: () => void;
}

/** A message the user sent while the conversation was at its concurrency cap, or explicitly
 * queued. Drained in order as runs finish. */
export interface GlobalChatQueuedMessage {
	id: string;
	conversationId: string;
	content: string;
	interaction?: IChatMessageInteraction;
	/** The UI already reflects this operation; draining must not undo later reactions. */
	reactionAccepted?: boolean;
	/** Raw browser files, held until the send actually happens (they are uploaded at send time). */
	files?: File[];
	nativeRequest?: NativeActionRequest;
	pointedAt?: IAppPointedAt;
	createdAt: number;
}

export type GlobalToolPromptResolution =
	| { approved: boolean; remember: boolean }
	| { answer: unknown }
	| null;

/** One selectable option for an `ask_user` single/multiple-choice question. */
export type GlobalToolAskChoice = AskUserChoice;

/**
 * Parsed `ask_user` payload driving the inline prompt's input controls: one question, or the
 * batched BUILD intake form answered in a single card.
 */
export type GlobalToolAsk = AskUserForm;

/**
 * A pending frontend-tool approval or question from the global assistant, rendered inline in the
 * chat surface (above the input) instead of as a modal. `respond` resolves the bridge's promise.
 */
export interface GlobalToolPrompt {
	id: string;
	kind: "approval" | "ask" | "secret";
	/** The run that asks; absent when no run owns the request. */
	runId?: string;
	/** That run's chat (its bot's, or a Flux one), as it was when the prompt opened. */
	conversationId?: string;
	toolName: string;
	title: string;
	description?: string;
	/**
	 * App the pending action targets (from the tool's `app_id` argument). Lets the approval card
	 * resolve the raw id to the app's name + icon instead of showing the opaque id.
	 */
	appId?: string;
	/** Event of `appId` the action targets, so the card can show its name instead of its id. */
	eventId?: string;
	/** A gate that must never be answered without the user (e.g. the FlowScript deletion
	 * re-apply). Auto mode skips these — waiving permission never extends to deletions. */
	destructive?: boolean;
	/** False when this one request cannot be safely represented by a reusable approval scope. */
	rememberable?: boolean;
	/** The app a remembered approval is limited to; unset when it covers the tool in every app. */
	rememberAppId?: string;
	/** The turn read web pages first, so a standing grant for this call was set aside. */
	asksAgain?: "web_content";
	/** Complete proposed settings, retained separately from the approval summary. */
	configurationChanges?: Record<string, unknown>;
	/** Present only when `kind === "ask"`: drives freeform vs. single/multiple choice rendering. */
	ask?: GlobalToolAsk;
	/** Present only when `kind === "secret"`. */
	secret?: GlobalToolSecret;
	respond: (value: GlobalToolPromptResolution) => void;
}

/**
 * A bot's request for a secret. The prompt hands the typed value to `store` and nowhere else:
 * it is never part of the resolution, the debug record or any cache.
 */
export interface GlobalToolSecret {
	name: string;
	description: string;
	replace?: boolean;
	/** `sealed`: seal the value on this device to the bot's own key before it is stored. */
	store: (value: string, sealed?: boolean) => Promise<void>;
}

export interface PendingComponentsEntry {
	components: SurfaceComponent[];
	canvasSettings?: CanvasSettings;
	warnings?: string[];
	/** Builder the components were generated for — Apply refuses other surfaces. */
	surfaceId?: string;
	appId?: string;
	/**
	 * Request id of the flowpilot_widget call this entry previews while it is still generating.
	 * A live draft is display-only: never applied, dismissed, or auto-applied.
	 */
	draftRequestId?: string;
	/** The staged review a live draft covers; it comes back when the draft ends without staging. */
	coveredPending?: {
		pending: PendingComponentsEntry;
		ownerRunId: string | null;
	};
	/** The chat of the run that staged it; that chat's owner's auto mode may apply it. */
	conversationId?: string;
}

/**
 * Shared state for the global FlowPilot assistant. Lives outside the surface components so the same
 * conversation renders in the Bots tab's dock and in the docked bottom-right overlay: when the agent
 * navigates the user away from the Bots tab, the chat morphs into the overlay without losing context.
 */
interface GlobalChatState {
	/** Pending message handed off from the landing bar to the Bots tab. */
	draft: GlobalChatDraft | null;
	/** Native requests wait in order while model selection or execution capacity is unavailable. */
	nativeDrafts: GlobalChatDraft[];
	/** Docked overlay visibility, toggled when the agent navigates or the user opens the dock. */
	mode: GlobalChatMode;
	/** Whether automatic opens are suppressed because the user explicitly dismissed the dock. */
	overlayAutoOpenDismissed: boolean;
	/** Bumped whenever the conversation should come into view; the Bots tab's dock follows it. */
	revealRequest: number;
	/** Conversation currently shown in both the Bots tab and the overlay. */
	activeConversationId: string;
	/** Committed messages of the active conversation. */
	messages: IMessage[];
	/**
	 * Every in-flight turn in the app, keyed by run id, across ALL conversations — a run keeps
	 * streaming (and finalizing) when the user switches to another chat, and re-appears in place
	 * when they switch back.
	 */
	runs: Record<string, GlobalChatRun>;
	/** Messages waiting for capacity, in send order. Drained as runs finish. */
	queue: GlobalChatQueuedMessage[];
	/** Derived: the active conversation has at least one live run. Maintained on every runs write.
	 * This no longer gates sending — it only drives "is something happening" affordances. */
	isStreaming: boolean;
	/** Derived: live assistant bubbles of the active conversation, oldest run first. */
	streamingMessages: IMessage[];
	/**
	 * A route a tool asked to open, deferred until the agent turn finishes. Navigating mid-stream
	 * tears down the run, so tools (e.g. flowpilot_widget after creating a page) stash the target
	 * here and the bridge navigates once the REQUESTING run (`runId`) ends — scoping to the run
	 * keeps conversation switches from firing it early or unrelated runs from holding it hostage.
	 */
	pendingNavigation: { target: string; runId?: string } | null;
	/**
	 * A switch to another bot or a restore from history is still reading its conversation, so the
	 * chat on screen is about to be replaced. Landing a conversation ends it.
	 */
	conversationLoading: boolean;
	/** Pending inline approval/question from the global tool bridge (one at a time). */
	toolPrompt: GlobalToolPrompt | null;
	provider: AIProvider;
	/** Raw (un-prefixed) model id selected in the picker. */
	selectedModelId: string;
	/** Provider-specific reasoning effort ("" = use the selected model's default). */
	reasoningEffort: string;
	/** Embedding bit id used for profile-scoped memory ("" = memory off). */
	embeddingModelId: string;
	/** Flux's auto mode, shared by every Flux chat: waive tool-approval prompts and the
	 * pending-change review gate for Flux's runs. Deliberately not persisted — it resets on page
	 * load, unlike the picker preferences above. Never waives `ask_user` or destructive-deletion
	 * approval. Read it through `selectAutoMode` with the asking run's chat. */
	autoMode: boolean;
	/** Each bot's own auto mode, by bot id; a bot's runs never use Flux's. */
	botAutoMode: Readonly<Record<string, boolean>>;
	/** App chat events the agent surfaced inline in the global chat view. */
	inlineAppChats: InlineAppChat[];
	/** App UI pages the agent embedded inline in the global chat view (artifact-like). */
	inlineAppPages: InlineAppPage[];
	/** UI an app pushed while the agent called its chat headlessly (call_app_chat), shown as cards. */
	inlineAppSurfaces: InlineAppSurface[];
	/**
	 * Interactions (single/multiple choice, form) raised by a nested app-chat run (call_app_chat).
	 * Rendered by the chat body and answered on the interaction's channel, unblocking the app workflow
	 * while the outer call_app_chat tool call is still in flight. Deliberately conversation-scoped
	 * rather than run-scoped: these are independent cards keyed by their own ids, so interleaving
	 * them across concurrent runs is correct.
	 */
	activeInteractions: IInteractionRequest[];
	/**
	 * FlowScript workspace generated by the latest flowpilot_board run, streamed live so the chat
	 * shows the code as it is written (same panel as the board FlowPilot). There is one workspace
	 * panel, so this stays a single slot. Completed source stays visible and is restored from
	 * message history; `ownerRunId` keeps live previews scoped to their originating run.
	 */
	flowscriptWorkspace: FlowScriptWorkspaceCandidate | null;
	flowscriptWorkspaceOwnerRunId: string | null;
	/**
	 * Validated UI components generated by the latest flowpilot_widget run, staged in the chat for
	 * the user to review and apply to the open widget/page builder. Never auto-applied. Single slot
	 * with an owner tag, for the same reason as the FlowScript workspace. While a flowpilot_widget
	 * call generates, the slot shows its live draft instead.
	 */
	pendingComponents: PendingComponentsEntry | null;
	pendingComponentsOwnerRunId: string | null;

	setDraft: (draft: GlobalChatDraft) => void;
	/** Returns the pending draft once and clears it, so it is only auto-sent a single time. */
	consumeDraft: (expected?: GlobalChatDraft) => GlobalChatDraft | null;
	/** Explicitly open the dock, regardless of a previous dismissal. */
	openOverlay: () => void;
	/** Open the dock for agent/navigation activity unless the user dismissed it. */
	openOverlayIfAllowed: () => void;
	/** Close the dock and suppress automatic opens until FlowPilot is used on its full page again. */
	dismissOverlay: () => void;
	/** Re-enable automatic opens after renewed interaction on the full FlowPilot page. */
	enableOverlayAutoOpen: () => void;
	/** Close the dock without treating it as a user dismissal (for example on the full chat page). */
	closeOverlay: () => void;
	/** Ask the Bots tab to show the conversation in its dock (the overlay never opens there). */
	requestReveal: () => void;
	/** Defer a route change until the agent turn ends (navigating mid-stream breaks the run). */
	setPendingNavigation: (
		navigation: { target: string; runId?: string } | null,
	) => void;
	appendMessage: (message: IMessage) => void;
	/** Upsert a message by id — replaces an existing one (e.g. a restored streaming checkpoint that a
	 * resumed run finalizes) or appends it when new. Used to commit finished assistant replies. */
	commitMessage: (message: IMessage) => void;
	/** Register a new in-flight turn. Idempotent per run id — a resume re-attaches to the record. */
	startRun: (
		run: Pick<
			GlobalChatRun,
			| "runId"
			| "conversationId"
			| "selection"
			| "label"
			| "message"
			| "sourceAttachments"
		>,
	) => void;
	/** Replace a run's streaming bubble. No-op once the run has ended, so a late chunk from a
	 * cancelled transport cannot resurrect a finished bubble. */
	setRunMessage: (runId: string, message: IMessage | null) => void;
	setRunStatus: (runId: string, status: GlobalChatRunStatus) => void;
	/** Attach the transport teardown hook used by `cancelGlobalChatRun` (web SSE only). */
	setRunAbort: (runId: string, abort: (() => void) | undefined) => void;
	/** Drop the run record while retaining its completed source for review. */
	endRun: (runId: string) => void;
	/** Record a steering instruction against a live run so it renders while in flight. */
	addRunSteer: (runId: string, steer: GlobalChatSteer) => void;
	setRunSteerStatus: (
		runId: string,
		steerId: string,
		status: GlobalChatSteer["status"],
		error?: string,
	) => void;
	/** Append a message to the send queue. */
	enqueueMessage: (
		entry: Omit<GlobalChatQueuedMessage, "id" | "createdAt">,
	) => string;
	/** Remove one queued message (user deleted it, or it is being sent now). */
	removeQueuedMessage: (id: string) => void;
	/** Edit a queued message's text before it is sent. */
	updateQueuedMessage: (id: string, content: string) => void;
	/** Pop the oldest queued message of a conversation, or undefined when the queue is empty. */
	takeNextQueuedMessage: (
		conversationId: string,
	) => GlobalChatQueuedMessage | undefined;
	clearQueue: (conversationId?: string) => void;
	setConversationLoading: (loading: boolean) => void;
	setToolPrompt: (prompt: GlobalToolPrompt | null) => void;
	setProvider: (provider: AIProvider) => void;
	setSelectedModelId: (modelId: string) => void;
	setReasoningEffort: (effort: string) => void;
	setEmbeddingModelId: (modelId: string) => void;
	/** Explicit user picks also persist across sessions. The plain
	 * setters above stay non-persisting for internal "keep a valid model" fallbacks. */
	selectProvider: (provider: AIProvider) => void;
	selectModel: (modelId: string) => void;
	selectReasoningEffort: (effort: string) => void;
	selectEmbeddingModel: (modelId: string) => void;
	/** Auto mode of a chat's owner: its bot's, or Flux's (every Flux chat; the default). */
	setAutoMode: (autoMode: boolean, conversationId?: string) => void;
	/** `runId` anchors the card in that run's reply; without it only a sole live run anchors. */
	addInlineAppChat: (chat: Omit<InlineAppChat, "id">, runId?: string) => void;
	removeInlineAppChat: (id: string) => void;
	addInlineAppPage: (page: Omit<InlineAppPage, "id">, runId?: string) => void;
	/** Keep a live card's identity while navigation resolves it to another page Event. */
	retargetInlineAppPage: (id: string, eventId: string) => void;
	removeInlineAppPage: (id: string) => void;
	/** Unload the page and keep its card; `reopenInlineAppPage` loads it again. */
	closeInlineAppPage: (id: string) => void;
	reopenInlineAppPage: (id: string) => void;
	addInlineAppSurface: (
		surface: Omit<InlineAppSurface, "id">,
		runId?: string,
	) => void;
	removeInlineAppSurface: (id: string) => void;
	addPendingAppRef: (runId: string, appId: string) => void;
	/** Replace the nested run's steps and refresh that run's bubble so they render immediately. */
	setSubPlanSteps: (runId: string, steps: IPlanStep[]) => void;
	/** Merge app-chat interactions (upsert by id, promoting settled status) for inline rendering. */
	addInteractions: (interactions: IInteractionRequest[]) => void;
	/** Mark one interaction as responded so its inline card settles after the user answers. */
	setInteractionResponded: (interactionId: string, value: unknown) => void;
	clearInteractions: () => void;
	/** Append app-chat attachments (deduped by url) to that run's rendered files. */
	addSubAttachments: (runId: string, attachments: IAttachment[]) => void;
	/** Append nested-run usage stats (deduped) and merge them into the run's bubble live. */
	addSubUsageStats: (runId: string, stats: IChatUsageStat[]) => void;
	/** Upsert nested-run widgets (by instance id, longer-updates-wins) into the run's bubble. */
	addSubWidgets: (runId: string, widgets: IChatWidget[]) => void;
	/** Replace or clear the conversation pane from an app workflow. */
	setSubMainWidget: (runId: string, mainWidget: IChatMainWidget) => void;
	setFlowscriptWorkspace: (
		runId: string | null,
		workspace: FlowScriptWorkspaceCandidate | null,
	) => void;
	beginDebugReport: (
		messageId: string,
		metadata?: AgentDebugReportMetadata,
	) => void;
	recordDebugEvent: (messageId: string, event: IAgentDebugEvent) => void;
	finalizeDebugReport: (
		messageId: string,
		options: Parameters<typeof finalizeAgentDebugReport>[1],
	) => IAgentDebugReport | null;
	clearDebugReport: (messageId?: string) => void;
	setPendingComponents: (
		runId: string | null,
		pending: {
			components: SurfaceComponent[];
			canvasSettings?: CanvasSettings;
			warnings?: string[];
			surfaceId?: string;
			appId?: string;
		} | null,
	) => void;
	/**
	 * Show the live draft of flowpilot_widget call `requestId`, or end it with `null`. Drafts reach
	 * only the active conversation and never replace another call's draft; ending one restores
	 * the staged review it covered unless a real staged set superseded it.
	 */
	setPendingComponentsDraft: (
		runId: string,
		requestId: string,
		draft: Pick<
			PendingComponentsEntry,
			"components" | "canvasSettings" | "surfaceId" | "appId"
		> | null,
	) => void;
	/** Start a fresh Flux conversation (new id, cleared transcript). A bot has only its one. */
	newConversation: () => void;
	/** Resume a persisted conversation from history. */
	loadConversation: (conversationId: string, messages: IMessage[]) => void;
	/**
	 * Add saved rows the open conversation doesn't show yet, touching nothing else: its cards,
	 * reviews and live bubbles stay. A live run's checkpoint is its bubble, never a second message.
	 */
	mergeConversationMessages: (
		conversationId: string,
		messages: IMessage[],
	) => void;
	/**
	 * Move a bot's one conversation to the bot's new id, as when a bot on this device moves to the
	 * account and the server mints its id: the transcript on screen, queued sends, live runs, their
	 * restore pointers and the saved rows. Idempotent; a no-op when the bot never chatted.
	 */
	rebindBotChat: (fromBotId: string, toBotId: string) => Promise<void>;
}

/**
 * Re-fold a run's nested-agent buffers into its rendered bubble. Every sub-* write goes through
 * this so nested activity shows up immediately — the run's own channel is silent while a sub-agent
 * works, and without the fold the steps/widgets/usage would only appear on the next token.
 */
function foldSubBuffers(run: GlobalChatRun): GlobalChatRun {
	const message = run.message;
	if (!message) return run;
	const ownSteps = (message.plan_steps ?? []).filter(
		(step) => !step.id.startsWith(SUB_STEP_PREFIX),
	);
	const usage = mergeUsageStats(message.usage_stats ?? [], run.subUsageStats);
	return {
		...run,
		message: {
			...message,
			// The run's conversation wins, so a reply follows its bot's chat when that is rebound.
			sessionId: run.conversationId,
			flowscript_workspace:
				run.flowscriptWorkspace ?? message.flowscript_workspace,
			plan_steps: [...ownSteps, ...run.subPlanSteps],
			files: run.subAttachments.length > 0 ? run.subAttachments : message.files,
			widgets: run.subWidgets.length > 0 ? run.subWidgets : message.widgets,
			main_widget: run.subMainWidget ?? message.main_widget,
			usage_stats: usage.length > 0 ? usage : undefined,
			app_refs:
				run.pendingAppRefs.length > 0
					? [...run.pendingAppRefs]
					: message.app_refs,
			debug_report: run.debugReport ?? message.debug_report,
		},
	};
}

/**
 * Cards are added by tools without a run id, so only an unambiguous owner anchors: exactly one
 * turn streaming anywhere, in the conversation on screen. Otherwise the card keeps the
 * after-transcript placement rather than landing in the wrong reply.
 */
function streamingReplyAnchor(
	state: GlobalChatState,
	runId?: string,
): InlineCardAnchor {
	const runs = Object.values(state.runs);
	const run = runId
		? state.runs[runId]
		: runs.length === 1
			? runs[0]
			: undefined;
	const message =
		run?.conversationId === state.activeConversationId ? run.message : null;
	if (!message) return {};
	return {
		messageId: message.id,
		content_offset: joinContentText(message.inner.content).length,
	};
}

/** Recompute the two views the UI subscribes to. Called on every write to `runs`. */
function deriveRunViews(
	runs: Record<string, GlobalChatRun>,
	activeConversationId: string,
): Pick<GlobalChatState, "runs" | "isStreaming" | "streamingMessages"> {
	const live = Object.values(runs)
		.filter((run) => run.conversationId === activeConversationId)
		.sort((a, b) => a.startedAt - b.startedAt);
	const streamingMessages: IMessage[] = [];
	for (const run of live) if (run.message) streamingMessages.push(run.message);
	return { runs, isStreaming: live.length > 0, streamingMessages };
}

/** Apply a patch to one run. Unknown run ids and no-op patches leave the store untouched, so a
 * late event from a torn-down transport can never resurrect a finished run. */
function patchRun(
	state: GlobalChatState,
	runId: string,
	patch: (run: GlobalChatRun) => GlobalChatRun,
): Partial<GlobalChatState> | GlobalChatState {
	const existing = state.runs[runId];
	if (!existing) return state;
	const next = patch(existing);
	if (next === existing) return state;
	return deriveRunViews(
		{ ...state.runs, [runId]: next },
		state.activeConversationId,
	);
}

function isRetainedFlowScriptWorkspace(
	workspace: FlowScriptWorkspaceCandidate | null | undefined,
): workspace is FlowScriptWorkspaceCandidate {
	return Boolean(workspace?.source.trim()) && workspace?.status !== "drafting";
}

function restoreFlowScriptWorkspace(
	runs: Record<string, GlobalChatRun>,
	conversationId: string,
	messages: IMessage[],
): Pick<
	GlobalChatState,
	"flowscriptWorkspace" | "flowscriptWorkspaceOwnerRunId"
> {
	const candidates = messages
		.filter((message) => message.sessionId === conversationId)
		.map((message) => ({
			workspace: message.flowscript_workspace,
			timestamp: message.timestamp,
			owner: null as string | null,
		}));
	for (const run of Object.values(runs)) {
		if (run.conversationId !== conversationId) continue;
		candidates.push({
			workspace: run.flowscriptWorkspace,
			timestamp: run.message?.timestamp ?? run.startedAt,
			owner: run.runId,
		});
	}
	const latest = candidates
		.filter((candidate) => isRetainedFlowScriptWorkspace(candidate.workspace))
		.sort((left, right) => left.timestamp - right.timestamp)
		.at(-1);
	return {
		flowscriptWorkspace: latest?.workspace ?? null,
		flowscriptWorkspaceOwnerRunId: latest?.owner ?? null,
	};
}

/** The in-memory side of moving a conversation to a new id; the same state when it holds none. */
function rebindConversationState(
	state: GlobalChatState,
	from: string,
	to: string,
): Partial<GlobalChatState> | GlobalChatState {
	const active = state.activeConversationId === from;
	const movedRuns = Object.values(state.runs).filter(
		(run) => run.conversationId === from,
	);
	const queueMoves = state.queue.some((entry) => entry.conversationId === from);
	if (!active && movedRuns.length === 0 && !queueMoves) return state;
	const runs = { ...state.runs };
	for (const run of movedRuns) {
		runs[run.runId] = foldSubBuffers({ ...run, conversationId: to });
	}
	const activeConversationId = active ? to : state.activeConversationId;
	return {
		...deriveRunViews(runs, activeConversationId),
		activeConversationId,
		messages: active
			? state.messages.map((message) =>
					message.sessionId === from ? { ...message, sessionId: to } : message,
				)
			: state.messages,
		queue: state.queue.map((entry) =>
			entry.conversationId === from ? { ...entry, conversationId: to } : entry,
		),
	};
}

/** A staged set keeps the chat of the run that staged it, whose owner's auto mode may apply it. */
function withStagingChat(
	state: GlobalChatState,
	runId: string | null,
	pending: PendingComponentsEntry | null,
): PendingComponentsEntry | null {
	const conversationId = runId ? state.runs[runId]?.conversationId : undefined;
	return pending && conversationId ? { ...pending, conversationId } : pending;
}

function setInlineAppPageClosed(
	state: GlobalChatState,
	id: string,
	closed: boolean,
): Partial<GlobalChatState> | GlobalChatState {
	const page = state.inlineAppPages.find((candidate) => candidate.id === id);
	if (!page || Boolean(page.closed) === closed) return state;
	return {
		inlineAppPages: state.inlineAppPages.map((candidate) =>
			candidate.id === id ? { ...candidate, closed } : candidate,
		),
	};
}

function switchConversation(
	state: GlobalChatState,
	conversationId: string,
	messages: IMessage[],
): Partial<GlobalChatState> {
	return {
		activeConversationId: conversationId,
		conversationLoading: false,
		messages,
		inlineAppChats: [],
		inlineAppPages: [],
		inlineAppSurfaces: [],
		activeInteractions: [],
		...restoreFlowScriptWorkspace(state.runs, conversationId, messages),
		pendingComponents: null,
		pendingComponentsOwnerRunId: null,
		// Runs survive the switch; only the derived views are re-scoped to the new conversation.
		...deriveRunViews(state.runs, conversationId),
	};
}

export const useGlobalChatStore = create<GlobalChatState>((set, get) => ({
	draft: null,
	nativeDrafts: [],
	mode: "closed",
	overlayAutoOpenDismissed: false,
	revealRequest: 0,
	activeConversationId: createId(),
	messages: [],
	runs: {},
	queue: [],
	isStreaming: false,
	streamingMessages: [],
	pendingNavigation: null,
	conversationLoading: false,
	toolPrompt: null,
	provider: "bits",
	selectedModelId: "",
	reasoningEffort: "",
	embeddingModelId: "",
	autoMode: false,
	botAutoMode: {},
	inlineAppChats: [],
	inlineAppPages: [],
	inlineAppSurfaces: [],
	activeInteractions: [],
	flowscriptWorkspace: null,
	flowscriptWorkspaceOwnerRunId: null,
	pendingComponents: null,
	pendingComponentsOwnerRunId: null,

	setDraft: (draft) => {
		const before = get();
		set((state) => {
			const incomingNative = Boolean(draft.nativeRequest || draft.nativeScope);
			const pending = [state.draft, ...state.nativeDrafts];
			if (
				draft.nativeRequest &&
				pending.some(
					(item) =>
						item?.nativeRequest?.id === draft.nativeRequest?.id &&
						item?.nativeRequest?.scope === draft.nativeRequest?.scope,
				)
			)
				return state;
			if (!state.draft) return { draft };
			if (incomingNative) {
				if (state.nativeDrafts.length >= 31)
					throw new Error(
						"Too many pending FlowPilot requests. Try again after a response finishes.",
					);
				return { nativeDrafts: [...state.nativeDrafts, draft] };
			}
			// Hero-bar drafts still replace one another, while accepted native requests stay queued.
			if (state.draft.nativeRequest || state.draft.nativeScope)
				return { draft, nativeDrafts: [state.draft, ...state.nativeDrafts] };
			return { draft };
		});
		// Only the mounted chat body sends drafts, so a queued one asks to be shown.
		if (get() !== before) get().requestReveal();
	},
	consumeDraft: (expected) => {
		const { draft, nativeDrafts } = get();
		if (expected && draft !== expected) return null;
		if (draft)
			set({
				draft: nativeDrafts[0] ?? null,
				nativeDrafts: nativeDrafts.slice(1),
			});
		return draft;
	},
	openOverlay: () => {
		persistOverlayMode("overlay");
		set({ mode: "overlay" });
	},
	openOverlayIfAllowed: () => {
		if (
			get().overlayAutoOpenDismissed ||
			readPersistedOverlayAutoOpenDismissed()
		) {
			set({ overlayAutoOpenDismissed: true });
			return;
		}
		persistOverlayMode("overlay");
		set({ mode: "overlay" });
	},
	dismissOverlay: () => {
		persistOverlayMode("closed");
		persistOverlayAutoOpenDismissed(true);
		set({ mode: "closed", overlayAutoOpenDismissed: true });
	},
	enableOverlayAutoOpen: () => {
		if (
			!get().overlayAutoOpenDismissed &&
			!readPersistedOverlayAutoOpenDismissed()
		) {
			return;
		}
		persistOverlayAutoOpenDismissed(false);
		set({ overlayAutoOpenDismissed: false });
	},
	closeOverlay: () => {
		persistOverlayMode("closed");
		set({ mode: "closed" });
	},
	requestReveal: () =>
		set((state) => ({ revealRequest: state.revealRequest + 1 })),
	setPendingNavigation: (pendingNavigation) => set({ pendingNavigation }),
	// Both writers are conversation-guarded: a run that finishes after the user switched chats must
	// not splice its reply into the transcript now on screen. It is still persisted to IndexedDB by
	// the stream engine, so switching back shows it.
	appendMessage: (incoming) =>
		set((state) => {
			const message = addressedNow(incoming);
			return message.sessionId &&
				message.sessionId !== state.activeConversationId
				? state
				: { messages: [...state.messages, message] };
		}),
	commitMessage: (incoming) =>
		set((state) => {
			const message = addressedNow(incoming);
			if (
				message.sessionId &&
				message.sessionId !== state.activeConversationId
			) {
				return state;
			}
			const index = state.messages.findIndex((m) => m.id === message.id);
			if (index === -1) return { messages: [...state.messages, message] };
			const messages = [...state.messages];
			messages[index] = message;
			return { messages };
		}),
	startRun: ({
		runId,
		conversationId: addressedTo,
		selection,
		label,
		message: addressedMessage,
		sourceAttachments,
	}) =>
		set((state) => {
			const existing = state.runs[runId];
			if (existing) {
				// Re-entrant for resumes: keep the buffers the previous attachment accumulated.
				return deriveRunViews(
					{ ...state.runs, [runId]: { ...existing, status: "streaming" } },
					state.activeConversationId,
				);
			}
			const conversationId = currentConversationId(addressedTo);
			const message = addressedMessage && addressedNow(addressedMessage);
			return deriveRunViews(
				{
					...state.runs,
					[runId]: {
						runId,
						conversationId,
						selection,
						label,
						sourceAttachments,
						message,
						flowscriptWorkspace: isRetainedFlowScriptWorkspace(
							message?.flowscript_workspace,
						)
							? message.flowscript_workspace
							: undefined,
						status: "streaming",
						startedAt: Date.now(),
						subPlanSteps: [],
						subAttachments: [],
						subUsageStats: [],
						subWidgets: [],
						pendingAppRefs: [],
						debugReport: null,
						steers: [],
					},
				},
				state.activeConversationId,
			);
		}),
	setRunMessage: (runId, message) =>
		set((state) =>
			patchRun(state, runId, (run) => foldSubBuffers({ ...run, message })),
		),
	setRunStatus: (runId, status) =>
		set((state) =>
			patchRun(state, runId, (run) =>
				run.status === status ? run : { ...run, status },
			),
		),
	setRunAbort: (runId, abort) =>
		set((state) => patchRun(state, runId, (run) => ({ ...run, abort }))),
	endRun: (runId) =>
		set((state) => {
			const run = state.runs[runId];
			if (!run) return state;
			const runs = { ...state.runs };
			delete runs[runId];
			return {
				...deriveRunViews(runs, state.activeConversationId),
				// Keep complete source after the turn; an unfinished preview falls back to history.
				...(state.flowscriptWorkspaceOwnerRunId === runId
					? run.conversationId === state.activeConversationId &&
						isRetainedFlowScriptWorkspace(run.flowscriptWorkspace)
						? {
								flowscriptWorkspace: run.flowscriptWorkspace,
								flowscriptWorkspaceOwnerRunId: null,
							}
						: restoreFlowScriptWorkspace(
								runs,
								state.activeConversationId,
								state.messages,
							)
					: {}),
			};
		}),
	addRunSteer: (runId, steer) =>
		set((state) =>
			patchRun(state, runId, (run) => ({
				...run,
				steers: [...run.steers, steer],
			})),
		),
	setRunSteerStatus: (runId, steerId, status, error) =>
		set((state) =>
			patchRun(state, runId, (run) => ({
				...run,
				steers: run.steers.map((steer) =>
					steer.id === steerId ? { ...steer, status, error } : steer,
				),
			})),
		),
	enqueueMessage: (entry) => {
		const id = createId();
		const conversationId = currentConversationId(entry.conversationId);
		set((state) => ({
			queue: [
				...state.queue,
				{ ...entry, conversationId, id, createdAt: Date.now() },
			],
		}));
		return id;
	},
	removeQueuedMessage: (id) =>
		set((state) => {
			const queue = state.queue.filter((entry) => entry.id !== id);
			return queue.length === state.queue.length ? state : { queue };
		}),
	updateQueuedMessage: (id, content) =>
		set((state) => ({
			queue: state.queue.map((entry) =>
				entry.id === id ? { ...entry, content } : entry,
			),
		})),
	takeNextQueuedMessage: (addressedTo) => {
		const conversationId = currentConversationId(addressedTo);
		const next = get().queue.find(
			(entry) => entry.conversationId === conversationId,
		);
		if (!next) return undefined;
		set((state) => ({
			queue: state.queue.filter((entry) => entry.id !== next.id),
		}));
		return next;
	},
	clearQueue: (addressedTo) =>
		set((state) => {
			if (!addressedTo) return { queue: [] };
			const conversationId = currentConversationId(addressedTo);
			return {
				queue: state.queue.filter(
					(entry) => entry.conversationId !== conversationId,
				),
			};
		}),
	setConversationLoading: (conversationLoading) => set({ conversationLoading }),
	setToolPrompt: (toolPrompt) => set({ toolPrompt }),
	setProvider: (provider) => set({ provider }),
	setSelectedModelId: (selectedModelId) => set({ selectedModelId }),
	setReasoningEffort: (reasoningEffort) => set({ reasoningEffort }),
	selectProvider: (provider) => {
		// Bind legacy model preferences before changing their saved provider.
		try {
			if (
				localStorage.getItem(AGENT_MODEL_KEY) &&
				!localStorage.getItem(AGENT_MODEL_PROVIDER_KEY)
			) {
				persistAgentPref(
					AGENT_MODEL_PROVIDER_KEY,
					localStorage.getItem(AGENT_PROVIDER_KEY) ?? get().provider,
				);
			}
		} catch {}
		persistAgentPref(AGENT_PROVIDER_KEY, provider);
		set({
			provider,
			...(provider !== get().provider && { selectedModelId: "" }),
		});
	},
	selectModel: (selectedModelId) => {
		persistAgentPref(AGENT_MODEL_KEY, selectedModelId);
		persistAgentPref(AGENT_MODEL_PROVIDER_KEY, get().provider);
		set({ selectedModelId });
	},
	selectReasoningEffort: (reasoningEffort) => {
		persistAgentPref(AGENT_REASONING_KEY, reasoningEffort);
		set({ reasoningEffort });
	},
	setEmbeddingModelId: (embeddingModelId) => set({ embeddingModelId }),
	selectEmbeddingModel: (embeddingModelId) => {
		persistAgentPref(AGENT_EMBEDDING_MODEL_KEY, embeddingModelId);
		set({ embeddingModelId });
	},
	setAutoMode: (autoMode, conversationId) => {
		const botId = conversationId
			? conversationBotId(currentConversationId(conversationId))
			: null;
		if (botId === null) {
			set({ autoMode });
			return;
		}
		set((state) => ({
			botAutoMode: { ...state.botAutoMode, [botId]: autoMode },
		}));
	},
	addInlineAppChat: (chat, runId) =>
		set((state) => {
			// One card per (app, event) — surfacing the same chat twice just keeps the existing card.
			if (
				state.inlineAppChats.some(
					(existing) =>
						existing.appId === chat.appId && existing.eventId === chat.eventId,
				)
			) {
				return state;
			}
			return {
				inlineAppChats: [
					...state.inlineAppChats,
					{ ...streamingReplyAnchor(state, runId), ...chat, id: createId() },
				],
			};
		}),
	removeInlineAppChat: (id) =>
		set((state) => ({
			inlineAppChats: state.inlineAppChats.filter((chat) => chat.id !== id),
		})),
	addInlineAppPage: (page, runId) =>
		set((state) => {
			// One card per (app, event) — embedding the same page twice keeps the existing card,
			// and loads it again when the user had closed it.
			const existing = state.inlineAppPages.find(
				(candidate) =>
					candidate.appId === page.appId && candidate.eventId === page.eventId,
			);
			if (existing) {
				return existing.closed
					? {
							inlineAppPages: state.inlineAppPages.map((candidate) =>
								candidate.id === existing.id
									? { ...candidate, closed: false }
									: candidate,
							),
						}
					: state;
			}
			return {
				inlineAppPages: [
					...state.inlineAppPages,
					{ ...streamingReplyAnchor(state, runId), ...page, id: createId() },
				],
			};
		}),
	retargetInlineAppPage: (id, eventId) =>
		set((state) => {
			const current = state.inlineAppPages.find((page) => page.id === id);
			if (!current) return state;

			let changed = current.eventId !== eventId;
			const inlineAppPages = state.inlineAppPages.flatMap((page) => {
				if (page.id === id) {
					return page.eventId === eventId ? [page] : [{ ...page, eventId }];
				}
				if (page.appId === current.appId && page.eventId === eventId) {
					changed = true;
					return [];
				}
				return [page];
			});

			return changed ? { inlineAppPages } : state;
		}),
	removeInlineAppPage: (id) =>
		set((state) => ({
			inlineAppPages: state.inlineAppPages.filter((page) => page.id !== id),
		})),
	closeInlineAppPage: (id) =>
		set((state) => setInlineAppPageClosed(state, id, true)),
	reopenInlineAppPage: (id) =>
		set((state) => setInlineAppPageClosed(state, id, false)),
	addInlineAppSurface: (surface, runId) =>
		set((state) => {
			if (surface.surfaces.length === 0) return state;
			return {
				inlineAppSurfaces: [
					...state.inlineAppSurfaces,
					{ ...streamingReplyAnchor(state, runId), ...surface, id: createId() },
				],
			};
		}),
	removeInlineAppSurface: (id) =>
		set((state) => ({
			inlineAppSurfaces: state.inlineAppSurfaces.filter(
				(surface) => surface.id !== id,
			),
		})),
	addPendingAppRef: (runId, appId) =>
		set((state) =>
			patchRun(state, runId, (run) =>
				run.pendingAppRefs.includes(appId)
					? run
					: foldSubBuffers({
							...run,
							pendingAppRefs: [...run.pendingAppRefs, appId],
						}),
			),
		),
	setSubPlanSteps: (runId, subPlanSteps) =>
		set((state) =>
			patchRun(state, runId, (run) => {
				// Anchor each sub-step where the parent's text stood when it first appeared, so it
				// renders inline next to the tool call it belongs to. Re-publishes rebuild the step
				// objects from scratch — keep the first-seen anchor or the steps would drift.
				const priorAnchors = new Map(
					run.subPlanSteps.map((step) => [step.id, step.content_offset]),
				);
				const content = run.message?.inner.content;
				const anchor = typeof content === "string" ? content.length : 0;
				const anchored = subPlanSteps.map((step) =>
					step.content_offset !== undefined
						? step
						: {
								...step,
								content_offset: priorAnchors.get(step.id) ?? anchor,
							},
				);
				return foldSubBuffers({ ...run, subPlanSteps: anchored });
			}),
		),
	addInteractions: (interactions) =>
		set((state) => {
			const byId = new Map(state.activeInteractions.map((i) => [i.id, i]));
			let changed = false;
			for (const interaction of interactions) {
				const existing = byId.get(interaction.id);
				// Add new interactions; let a non-pending update supersede a pending one, but never
				// let a late "pending" echo overwrite a response the user already submitted.
				if (!existing) {
					byId.set(interaction.id, interaction);
					changed = true;
				} else if (
					existing.status === "pending" &&
					interaction.status !== "pending"
				) {
					byId.set(interaction.id, interaction);
					changed = true;
				}
			}
			return changed
				? { activeInteractions: Array.from(byId.values()) }
				: state;
		}),
	setInteractionResponded: (interactionId, value) =>
		set((state) => ({
			activeInteractions: state.activeInteractions.map((interaction) =>
				interaction.id === interactionId
					? {
							...interaction,
							status: "responded" as const,
							response_value: value,
						}
					: interaction,
			),
		})),
	clearInteractions: () =>
		set((state) =>
			state.activeInteractions.length > 0 ? { activeInteractions: [] } : state,
		),
	addSubAttachments: (runId, attachments) =>
		set((state) =>
			patchRun(state, runId, (run) => {
				if (attachments.length === 0) return run;
				const urlOf = (attachment: IAttachment) =>
					typeof attachment === "string" ? attachment : attachment.url;
				const seen = new Set(run.subAttachments.map(urlOf));
				const fresh = attachments.filter((attachment) => {
					const url = urlOf(attachment);
					if (seen.has(url)) return false;
					seen.add(url);
					return true;
				});
				if (fresh.length === 0) return run;
				return foldSubBuffers({
					...run,
					subAttachments: [...run.subAttachments, ...fresh],
				});
			}),
		),
	addSubUsageStats: (runId, stats) =>
		set((state) =>
			patchRun(state, runId, (run) => {
				if (stats.length === 0) return run;
				const merged = mergeUsageStats(run.subUsageStats, stats);
				if (
					merged.length === run.subUsageStats.length &&
					merged.every((stat, index) => stat === run.subUsageStats[index])
				)
					return run;
				return foldSubBuffers({
					...run,
					subUsageStats: merged,
				});
			}),
		),
	addSubWidgets: (runId, widgets) =>
		set((state) =>
			patchRun(state, runId, (run) => {
				// Anchor against the parent's reply — the nested run's own offsets index text that is
				// never rendered — and keep the first-seen anchor across re-publishes.
				const subWidgets = mergeChatWidgets(
					run.subWidgets,
					widgets,
					joinContentText(run.message?.inner.content).length,
				);
				return subWidgets === run.subWidgets
					? run
					: foldSubBuffers({ ...run, subWidgets });
			}),
		),
	setSubMainWidget: (runId, subMainWidget) =>
		set((state) =>
			patchRun(state, runId, (run) =>
				run.subMainWidget === subMainWidget
					? run
					: foldSubBuffers({ ...run, subMainWidget }),
			),
		),
	setFlowscriptWorkspace: (runId, flowscriptWorkspace) =>
		set((state) => {
			const run = runId ? state.runs[runId] : undefined;
			if (runId && !run) return state;
			const runPatch =
				runId && isRetainedFlowScriptWorkspace(flowscriptWorkspace)
					? patchRun(state, runId, (current) =>
							foldSubBuffers({
								...current,
								flowscriptWorkspace,
							}),
						)
					: {};
			if (run && run.conversationId !== state.activeConversationId) {
				return runPatch;
			}
			// A run may only clear the workspace it owns — otherwise a finishing board sub-agent
			// would wipe a concurrent run's freshly generated code out of the shared panel.
			if (
				!flowscriptWorkspace &&
				runId &&
				state.flowscriptWorkspaceOwnerRunId &&
				state.flowscriptWorkspaceOwnerRunId !== runId
			) {
				return state;
			}
			return {
				...runPatch,
				flowscriptWorkspace,
				flowscriptWorkspaceOwnerRunId: flowscriptWorkspace ? runId : null,
			};
		}),
	// The debug report is addressed by message id, which IS the run id — so these route straight
	// into the owning run's record and never touch a sibling run's report.
	beginDebugReport: (messageId, metadata) => {
		beginAgentGenerationMetrics(messageId, metadata?.startedAtMs);
		if (!FLOWPILOT_DEBUG_ENABLED) return;
		set((state) =>
			patchRun(state, messageId, (run) =>
				run.debugReport
					? run
					: foldSubBuffers({
							...run,
							debugReport: createAgentDebugReport(messageId, metadata),
						}),
			),
		);
	},
	recordDebugEvent: (messageId, event) => {
		recordAgentGenerationMetricEvent(messageId, event);
		if (!FLOWPILOT_DEBUG_ENABLED) return;
		set((state) =>
			patchRun(state, messageId, (run) =>
				run.debugReport
					? foldSubBuffers({
							...run,
							debugReport: recordAgentDebugEvent(run.debugReport, event),
						})
					: run,
			),
		);
	},
	finalizeDebugReport: (messageId, options) => {
		finalizeAgentGenerationMetrics(messageId, options.outcome, {
			publish: !FLOWPILOT_DEBUG_ENABLED,
			failure: { code: options.terminalCode, message: options.summary },
		});
		if (!FLOWPILOT_DEBUG_ENABLED) return null;
		const report = get().runs[messageId]?.debugReport;
		if (!report) return null;
		const finalized = finalizeAgentDebugReport(report, options);
		set((state) =>
			patchRun(state, messageId, (run) =>
				foldSubBuffers({ ...run, debugReport: finalized }),
			),
		);
		return finalized;
	},
	clearDebugReport: (messageId) => {
		if (messageId) clearAgentGenerationMetrics(messageId);
		if (!messageId) return;
		set((state) =>
			patchRun(state, messageId, (run) =>
				run.debugReport ? { ...run, debugReport: null } : run,
			),
		);
	},
	setPendingComponents: (runId, pendingComponents) =>
		set((state) => {
			if (
				!pendingComponents &&
				runId &&
				state.pendingComponentsOwnerRunId &&
				state.pendingComponentsOwnerRunId !== runId
			) {
				return state;
			}
			return {
				pendingComponents: withStagingChat(state, runId, pendingComponents),
				pendingComponentsOwnerRunId: pendingComponents ? runId : null,
			};
		}),
	setPendingComponentsDraft: (runId, requestId, draft) =>
		set((state) => {
			const current = state.pendingComponents;
			const ownDraft = current?.draftRequestId === requestId ? current : null;
			if (!draft) {
				if (!ownDraft) return state;
				return {
					pendingComponents: ownDraft.coveredPending?.pending ?? null,
					pendingComponentsOwnerRunId:
						ownDraft.coveredPending?.ownerRunId ?? null,
				};
			}
			if (current?.draftRequestId && !ownDraft) return state;
			if (state.runs[runId]?.conversationId !== state.activeConversationId)
				return state;
			const coveredPending = ownDraft
				? ownDraft.coveredPending
				: current
					? {
							pending: current,
							ownerRunId: state.pendingComponentsOwnerRunId,
						}
					: undefined;
			return {
				pendingComponents: {
					...draft,
					draftRequestId: requestId,
					...(coveredPending ? { coveredPending } : {}),
				},
				pendingComponentsOwnerRunId: runId,
			};
		}),
	// Start a fresh conversation WITHOUT touching `mode`: clicking "New chat" (or deleting the
	// active chat) from the docked overlay must keep the dock open, not close it. Runs of OTHER
	// conversations are deliberately preserved — switching chats no longer kills what is in flight.
	newConversation: () => {
		// Drop the restore pointers, or the next surface mount (or the way back from a bot's chat)
		// silently swaps the fresh conversation back to the previous one.
		try {
			sessionStorage.removeItem(LAST_CONVERSATION_KEY);
			sessionStorage.removeItem(LAST_FLUX_CONVERSATION_KEY);
		} catch {
			// storage unavailable — restore is best-effort anyway
		}
		set((state) => switchConversation(state, createId(), []));
	},
	loadConversation: (conversationId, messages) =>
		set((state) =>
			switchConversation(
				state,
				conversationId,
				messages.map(markRestoredMessageDebugReportStale),
			),
		),
	mergeConversationMessages: (conversationId, messages) =>
		set((state) => {
			if (state.activeConversationId !== conversationId) return state;
			const shown = new Set(state.messages.map((message) => message.id));
			const missing = messages.filter(
				(message) => !shown.has(message.id) && !state.runs[message.id],
			);
			if (missing.length === 0) return state;
			return {
				messages: [
					...state.messages,
					...missing.map(markRestoredMessageDebugReportStale),
				].sort((a, b) => a.timestamp - b.timestamp),
			};
		}),
	rebindBotChat: async (fromBotId, toBotId) => {
		const from = botConversationId(fromBotId);
		const to = botConversationId(toBotId);
		if (from === to) return;
		rememberMovedConversation(from, to);
		set((state) => rebindConversationState(state, from, to));
		// The engine imports this store, so it loads lazily here instead of at module scope.
		const { rebindSavedConversation } = await import("./global-chat-stream");
		await rebindSavedConversation(from, to);
	},
}));

function freezeTurnSelection(
	runId: string,
	selection: GlobalChatAgentSelection,
): GlobalChatTurnSelection {
	return Object.freeze({
		runId,
		provider: selection.provider,
		selectedModelId: selection.selectedModelId,
		reasoningEffort: selection.reasoningEffort,
	});
}

/**
 * Pin one run's execution selection. Idempotent per run id: once the run record exists, its stored
 * selection wins, so nested specialists of that run can never be moved to another model — while a
 * *different* concurrent run is free to pin its own. Before the run exists this just freezes a
 * snapshot for the caller to hand to `startRun`.
 */
export function beginGlobalChatTurnSelection(
	runId: string,
	selection?: GlobalChatAgentSelection,
): GlobalChatTurnSelection {
	const state = useGlobalChatStore.getState();
	const pinned = state.runs[runId]?.selection;
	if (pinned) return pinned;
	return freezeTurnSelection(
		runId,
		selection ?? {
			provider: state.provider,
			selectedModelId: state.selectedModelId,
			reasoningEffort: state.reasoningEffort,
		},
	);
}

/**
 * The immutable selection of a specific run. Falls back to the live picker only when the caller has
 * no run in hand — with concurrent runs, callers that omit `runId` are accepting whatever the user
 * currently has selected, not "the" active turn.
 */
export function getGlobalChatTurnSelection(
	runId?: string,
): GlobalChatAgentSelection {
	const state = useGlobalChatStore.getState();
	const pinned = runId ? state.runs[runId]?.selection : undefined;
	return (
		pinned ??
		Object.freeze({
			provider: state.provider,
			selectedModelId: state.selectedModelId,
			reasoningEffort: state.reasoningEffort,
		})
	);
}

/**
 * Whether a chat's runs act without asking: its bot's auto mode, or Flux's for a Flux chat. A
 * request no chat owns (`undefined`) is never waived.
 */
export function selectAutoMode(
	state: Pick<GlobalChatState, "autoMode" | "botAutoMode">,
	conversationId: string | undefined,
): boolean {
	if (conversationId === undefined) return false;
	const botId = conversationBotId(currentConversationId(conversationId));
	return botId === null ? state.autoMode : state.botAutoMode[botId] === true;
}

/** Whether the staged components may apply unreviewed: the staging chat owner's auto mode. */
export function selectPendingComponentsAutoMode(
	state: Pick<
		GlobalChatState,
		"autoMode" | "botAutoMode" | "pendingComponents"
	>,
): boolean {
	return selectAutoMode(state, state.pendingComponents?.conversationId);
}

/** The chat whose run asks through the open prompt, under its current id. */
export function selectToolPromptConversationId(
	state: Pick<GlobalChatState, "toolPrompt" | "runs">,
): string | undefined {
	const prompt = state.toolPrompt;
	const conversationId =
		(prompt?.runId && state.runs[prompt.runId]?.conversationId) ||
		prompt?.conversationId;
	return conversationId ? currentConversationId(conversationId) : undefined;
}

/**
 * Whether the open chat holds the prompt's card: its run is this chat's, or no run owns the prompt.
 * Any other chat only points at the asking one, Flux chats included.
 */
export function selectToolPromptHere(
	state: Pick<GlobalChatState, "toolPrompt" | "runs" | "activeConversationId">,
): boolean {
	if (!state.toolPrompt) return false;
	const asking = selectToolPromptConversationId(state);
	return asking === undefined || asking === state.activeConversationId;
}

/**
 * The bot the active conversation talks to; null for Flux. Read from the conversation id, so it can
 * never disagree with the transcript on screen.
 */
export function selectActiveBotId(
	state: Pick<GlobalChatState, "activeConversationId">,
): string | null {
	return conversationBotId(state.activeConversationId);
}

/** Live runs of a conversation (defaults to the active one), oldest first. */
export function selectGlobalChatRuns(
	state: GlobalChatState,
	conversationId?: string,
): GlobalChatRun[] {
	const target = currentConversationId(
		conversationId ?? state.activeConversationId,
	);
	return Object.values(state.runs)
		.filter((run) => run.conversationId === target)
		.sort((a, b) => a.startedAt - b.startedAt);
}

/** Queued messages of a conversation (defaults to the active one), in send order. */
export function selectGlobalChatQueue(
	state: GlobalChatState,
	conversationId?: string,
): GlobalChatQueuedMessage[] {
	const target = currentConversationId(
		conversationId ?? state.activeConversationId,
	);
	return state.queue.filter((entry) => entry.conversationId === target);
}

/** True when the conversation is at its concurrency cap and further sends must queue. */
export function isGlobalChatAtRunCapacity(
	state: GlobalChatState,
	conversationId?: string,
	preparingRunId?: string,
): boolean {
	return (
		selectGlobalChatRuns(state, conversationId).length +
			preparingChatReplies(conversationId ?? state.activeConversationId).filter(
				(reply) => reply.runId !== preparingRunId,
			).length >=
		MAX_CONCURRENT_GLOBAL_CHAT_RUNS
	);
}
