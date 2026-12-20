import { createId } from "@paralleldrive/cuid2";
import {
	readBotReaction,
	readCallHoldText,
} from "../../components/flowpilot/copilot-stream-parser";
import {
	isAgentBackendProvider,
	normalizeAIProvider,
} from "../../components/flowpilot/types";
import { applyMessageReaction } from "../../components/interfaces/chat-default/chat-message-interaction";
import { joinContentText } from "../../components/interfaces/chat-default/inline-segments";
import { copilotBackendConnectionCoordinator } from "../../hooks/copilot-backend-coordinator";
import {
	FLOWPILOT_DEBUG_ENABLED,
	stripFlowPilotDebugReport,
} from "../../lib/flowpilot-debug";
import {
	classifyAgentBackendError,
	shouldPersistAgentBackendDiagnostic,
} from "../../lib/flowpilot/agent-backend-diagnostics";
import { buildChatMessageError } from "../../lib/flowpilot/chat-error";
import { sanitizeFlowScriptForPersistence } from "../../lib/flowscript-persistence";
import { emitGuideEvent } from "../../lib/guide/guide-events";
import { isTauri } from "../../lib/platform";
import { IRole } from "../../lib/schema/llm/history";
import {
	recordChatActivity,
	removeChatActivity,
	retargetChatActivity,
} from "../chat-activity-store";
import {
	createAgentDebugStreamRecorder,
	summarizeAgentDebugRootOutcomes,
} from "./agent-debug-report";
import { loadLatest } from "./bot-history";
import { useBotHistoryStore } from "./bot-history-store";
import {
	activeBotTarget,
	botChatInInbox,
	botInbox,
	forgetBotTarget,
	resolveChatTarget,
} from "./bot-inbox";
import {
	applyStreamEvent,
	createStreamAccumulator,
	orderedSteps,
	readReplyAttachment,
	readReplyWidget,
} from "./copilot-stream-steps";
import {
	addressedNow,
	botConversationId,
	conversationBotId,
	conversationChatId,
	currentConversationId,
	isBotConversation,
} from "./global-chat-bots";
import {
	GLOBAL_CHAT_APP_ID,
	type IChatRunContext,
	type IMessage,
	globalChatDb,
} from "./global-chat-db";
import {
	getGlobalChatRunControl,
	registerGlobalChatRunControl,
	takeUnconsumedSteering,
	tauriGlobalChatRunControl,
	unregisterGlobalChatRunControl,
} from "./global-chat-run-control";
import {
	type GlobalChatAgentSelection,
	type GlobalChatSteer,
	LAST_CONVERSATION_KEY,
	LAST_FLUX_CONVERSATION_KEY,
	beginGlobalChatTurnSelection,
	readLastFluxConversation,
	rememberGlobalChatConversation,
	selectAutoMode,
	useGlobalChatStore,
} from "./global-chat-store";
import { createNativeAutoModeControl } from "./native-auto-mode";
import { createNativeStreamPresentation } from "./native-stream-presentation";
import { clearCallHold, noteCallHold } from "./voice-turn";

type GlobalChatStoreState = ReturnType<typeof useGlobalChatStore.getState>;

// The global-chat streaming engine lives here — OUTSIDE any React component — so a turn keeps
// streaming, checkpointing, and finalizing even as the conversation morphs between the Bots tab
// and the docked overlay (each unmounts the other) or the webview hard-reloads. All state is read
// from / written to the zustand store, never component-local refs, and every write is addressed by
// run id so N turns can stream at once. The Rust side mirrors every run into a resumable buffer
// keyed by `runId`; `resumeGlobalChatStream` re-attaches to all of them after a reload.

/** Session-scoped pointers to in-flight runs so a reload can re-attach to the live Rust streams. */
const ACTIVE_RUN_KEY = "flow-like:global-chat:active-run";

interface ActiveRun {
	conversationId: string;
	runId: string;
	agentSelection?: GlobalChatAgentSelection;
}

function writeActiveRuns(runs: ActiveRun[]) {
	try {
		if (runs.length === 0) sessionStorage.removeItem(ACTIVE_RUN_KEY);
		else sessionStorage.setItem(ACTIVE_RUN_KEY, JSON.stringify(runs));
	} catch {
		// resumability is best-effort
	}
}

/** Remember a run that is streaming, so a reload mid-response can re-attach to it. */
export function setActiveRun(
	conversationId: string,
	runId: string,
	agentSelection?: GlobalChatAgentSelection,
) {
	const entry: ActiveRun = {
		conversationId: currentConversationId(conversationId),
		runId,
		...(agentSelection
			? {
					agentSelection: {
						provider: agentSelection.provider,
						selectedModelId: agentSelection.selectedModelId,
						reasoningEffort: agentSelection.reasoningEffort,
					},
				}
			: {}),
	};
	writeActiveRuns([
		...readActiveRuns().filter((run) => run.runId !== runId),
		entry,
	]);
}

function readAgentSelection(
	value: unknown,
): GlobalChatAgentSelection | undefined {
	if (!value || typeof value !== "object") return undefined;
	const candidate = value as Record<string, unknown>;
	if (
		candidate.provider !== "bits" &&
		candidate.provider !== "github-copilot" &&
		candidate.provider !== "codex" &&
		candidate.provider !== "claude-code" &&
		candidate.provider !== "copilot"
	) {
		return undefined;
	}
	if (
		typeof candidate.selectedModelId !== "string" ||
		typeof candidate.reasoningEffort !== "string"
	) {
		return undefined;
	}
	return Object.freeze({
		provider: candidate.provider,
		selectedModelId: candidate.selectedModelId,
		reasoningEffort: candidate.reasoningEffort,
	});
}

function parseActiveRun(value: unknown): ActiveRun | null {
	if (!value || typeof value !== "object") return null;
	const parsed = value as Record<string, unknown>;
	if (
		typeof parsed.conversationId !== "string" ||
		typeof parsed.runId !== "string"
	) {
		return null;
	}
	return {
		conversationId: parsed.conversationId,
		runId: parsed.runId,
		agentSelection: readAgentSelection(parsed.agentSelection),
	};
}

/** Every run that was in flight when the pointer was last written. */
export function readActiveRuns(): ActiveRun[] {
	try {
		const raw = sessionStorage.getItem(ACTIVE_RUN_KEY);
		if (!raw) return [];
		const parsed = JSON.parse(raw);
		// Tolerate the pre-concurrency single-object shape so an in-progress reload still resumes.
		const entries = Array.isArray(parsed) ? parsed : [parsed];
		return entries
			.map(parseActiveRun)
			.filter((run): run is ActiveRun => run !== null);
	} catch {
		return [];
	}
}

/** The most recently started in-flight run, or null. */
export function readActiveRun(): ActiveRun | null {
	const runs = readActiveRuns();
	return runs.length > 0 ? runs[runs.length - 1] : null;
}

export function clearActiveRun(runId?: string) {
	if (!runId) {
		writeActiveRuns([]);
		return;
	}
	const remaining = readActiveRuns().filter((run) => run.runId !== runId);
	writeActiveRuns(remaining);
}

/**
 * Last timestamp handed out, so consecutive messages never collide.
 *
 * A turn creates the question and its reply back-to-back, which lands both in the
 * same millisecond on any quick machine. The transcript sorts on `timestamp`, and
 * Dexie breaks ties by primary key — a random cuid — so after a reload the reply
 * could sort ahead of the question it answers. Strictly increasing stamps make the
 * order deterministic without touching any call site.
 */
let lastIssuedTimestamp = 0;

export function nextGlobalChatTimestamp(): number {
	lastIssuedTimestamp = Math.max(Date.now(), lastIssuedTimestamp + 1);
	return lastIssuedTimestamp;
}

export function makeGlobalChatMessage(
	role: IRole,
	content: string,
	sessionId: string,
): IMessage {
	return {
		id: createId(),
		appId: GLOBAL_CHAT_APP_ID,
		sessionId,
		inner: { role, content },
		files: [],
		tools: [],
		actions: [],
		timestamp: nextGlobalChatTimestamp(),
	};
}

/**
 * Conversations deleted in this session.
 *
 * Cancelling a run only *requests* teardown — the backend call returns on delivery, and the run's
 * own `finally` still commits its partial reply afterwards. Without this guard that write lands
 * under the sessionId that was just deleted, leaving message rows no session owns and nothing ever
 * collects (globalChatDb is not pruned). Ids are cuid2 and never reused, so membership is final.
 */
const deletedConversations = new Set<string>();

/** Version tag on every persisted {@link IChatRunContext}, so stored ratings survive shape changes. */
export const RUN_CONTEXT_SCHEMA = "flowpilot.run-context/v1";

export async function persistGlobalChatMessage(addressed: IMessage) {
	const message = addressedNow(addressed);
	if (deletedConversations.has(message.sessionId)) return false;
	if (activeBotTarget(message.sessionId)) return true;
	try {
		let persistedMessage = message;
		const workspace = message.flowscript_workspace;
		if (workspace) {
			const sanitized = sanitizeFlowScriptForPersistence(workspace.source);
			persistedMessage = {
				...message,
				flowscript_workspace:
					workspace.status !== "drafting" && sanitized.safe
						? { source: sanitized.source, status: workspace.status }
						: undefined,
			};
		}
		if (FLOWPILOT_DEBUG_ENABLED) {
			await globalChatDb.messages.put(persistedMessage);
			return true;
		}
		// Defense in depth: callers can pass restored or backend-provided messages that still carry
		// an old report. Production must never write that diagnostic payload back to history.
		await globalChatDb.messages.put(
			stripFlowPilotDebugReport(persistedMessage),
		);
		return true;
	} catch {
		// history persistence is best-effort in v1
		return false;
	}
}

/** Create/update the conversation's session row so it shows up in the history list. */
export async function persistGlobalChatSession(
	addressedTo: string,
	title: string,
) {
	const sessionId = currentConversationId(addressedTo);
	if (deletedConversations.has(sessionId)) return;
	if (activeBotTarget(sessionId)) return;
	try {
		const existing = await globalChatDb.sessions.get(sessionId);
		const now = Date.now();
		// Spread the existing row: this is a whole-row put, so anything not restated here would be
		// erased on the user's next send — `pinnedAt`, `boardId` and `mode` all live only on the row.
		await globalChatDb.sessions.put({
			...existing,
			id: sessionId,
			appId: GLOBAL_CHAT_APP_ID,
			// Sticky: the first title wins, so a user rename survives every later send.
			summarization: existing?.summarization || title.slice(0, 80),
			createdAt: existing?.createdAt ?? now,
			updatedAt: now,
		});
	} catch {
		// history persistence is best-effort in v1
	}
}

/**
 * Pin/unpin a conversation. Deliberately a partial `update` that leaves `updatedAt` alone —
 * touching it would yank the conversation into the "Today" group just for being pinned.
 */
export async function setGlobalChatSessionPinned(
	sessionId: string,
	pinned: boolean,
) {
	try {
		await globalChatDb.sessions.update(sessionId, {
			pinnedAt: pinned ? Date.now() : undefined,
		});
	} catch {
		// history mutation is best-effort
	}
}

/** Rename a conversation. Empty titles are ignored rather than blanking the row. */
export async function renameGlobalChatSession(
	sessionId: string,
	title: string,
) {
	const next = title.trim().slice(0, 80);
	if (!next) return;
	try {
		await globalChatDb.sessions.update(sessionId, { summarization: next });
	} catch {
		// history mutation is best-effort
	}
}

/**
 * Delete a conversation and its messages. Starts a fresh conversation when the deleted one was
 * active, so the surface is never left pointing at a session row that no longer exists.
 *
 * Live runs are cancelled first. Runs deliberately survive a conversation switch and keep
 * checkpointing into IndexedDB under their own conversation id, so deleting the rows out from
 * under one would let it re-create the session moments later — the conversation would visibly
 * come back from the dead.
 */
export async function deleteGlobalChatConversation(sessionId: string) {
	// Tombstone first: cancellation is not synchronous, so this is what actually stops a run's
	// in-flight checkpoint or its closing write from re-creating rows behind the delete.
	deletedConversations.add(sessionId);
	removeChatActivity({ kind: "flowpilot", sessionId });

	const state = useGlobalChatStore.getState();
	const liveRunIds = Object.values(state.runs)
		.filter((run) => run.conversationId === sessionId)
		.map((run) => run.runId);
	await Promise.allSettled(
		liveRunIds.map((runId) => cancelGlobalChatRun(runId)),
	);

	try {
		await globalChatDb.messages.where("sessionId").equals(sessionId).delete();
		await globalChatDb.sessions.delete(sessionId);
	} catch {
		// history mutation is best-effort
	}
	if (readLastFluxConversation() === sessionId) {
		try {
			sessionStorage.removeItem(LAST_FLUX_CONVERSATION_KEY);
		} catch {
			// restore pointers are best-effort
		}
	}

	// Re-read: cancelling a run mutates the store, so the pre-cancel snapshot is stale here.
	const current = useGlobalChatStore.getState();
	if (current.activeConversationId === sessionId) current.newConversation();
}

/**
 * The saved side of moving a conversation to a new id (`rebindBotChat`): reload pointers of live
 * runs, the restore pointer, its activity entry and the rows. Rows already under the new id are
 * kept, so repeating it changes nothing.
 */
export async function rebindSavedConversation(from: string, to: string) {
	const runs = readActiveRuns();
	if (runs.some((run) => run.conversationId === from)) {
		writeActiveRuns(
			runs.map((run) =>
				run.conversationId === from ? { ...run, conversationId: to } : run,
			),
		);
	}
	try {
		if (sessionStorage.getItem(LAST_CONVERSATION_KEY) === from) {
			sessionStorage.setItem(LAST_CONVERSATION_KEY, to);
		}
	} catch {
		// restore pointers are best-effort
	}
	retargetChatActivity(
		{ kind: "flowpilot", sessionId: from },
		{ kind: "flowpilot", sessionId: to },
	);
	await globalChatDb.transaction(
		"rw",
		globalChatDb.sessions,
		globalChatDb.messages,
		async () => {
			await globalChatDb.messages
				.where("sessionId")
				.equals(from)
				.modify({ sessionId: to });
			const session = await globalChatDb.sessions.get(from);
			if (!session) return;
			const existing = await globalChatDb.sessions.get(to);
			await globalChatDb.sessions.put({
				...session,
				...existing,
				id: to,
				createdAt: Math.min(
					session.createdAt,
					existing?.createdAt ?? session.createdAt,
				),
				updatedAt: Math.max(
					session.updatedAt,
					existing?.updatedAt ?? session.updatedAt,
				),
			});
			await globalChatDb.sessions.delete(from);
		},
	);
	// The chat may already show the new id (opened before the rows moved): bring the moved ones in.
	if (useGlobalChatStore.getState().activeConversationId !== to) return;
	const saved = await readTranscript(to);
	useGlobalChatStore.getState().mergeConversationMessages(to, saved);
}

interface DriveOptions {
	/** The assistant message shell being streamed into; its id MUST equal the run id. */
	responseMessage: IMessage;
	/** Immutable parent-turn provider/model/effort, shared with all nested specialists. */
	agentSelection?: GlobalChatAgentSelection;
	/** Short human label for this run's stop/steer controls (usually the user's prompt). */
	label?: string;
	/** True for a resume re-attach (guards against overwriting a restored checkpoint on a miss). */
	isResume?: boolean;
	/** Bounded/redacted user input metadata included in the persisted debug report. */
	inputPreview?: unknown;
	/** Exact files from the owning user turn, captured before concurrent turns can change history. */
	sourceAttachments?: IMessage["files"];
	/**
	 * Caller-only execution facts the engine cannot see (auto mode, memory, surface, the owning user
	 * message id). Merged into the message's persisted {@link IChatRunContext} so a rating months
	 * later still knows how the turn ran.
	 */
	runContext?: Partial<IChatRunContext>;
	/**
	 * Transport hook. Drives the underlying run and forwards every raw FlowPilot stream chunk to
	 * `onChunk`; resolves with the transport's result (the desktop Tauri command's return value or,
	 * on the web, the final `UnifiedCopilotResponse`). This is the ONE seam that differs between the
	 * desktop (Tauri Channel — see {@link tauriStart}) and browser (HTTP+SSE — see
	 * `global-chat-web-transport.ts`) transports; everything else in the engine is shared.
	 */
	start: (
		onChunk: (chunk: string) => void,
		onModel?: (modelId: string) => void,
	) => Promise<unknown>;
}

export function readNativeRunModel(
	chunk: string,
	runId: unknown,
): string | undefined | null {
	if (!chunk.startsWith("{")) return null;
	let frame: Record<string, unknown>;
	try {
		frame = JSON.parse(chunk);
	} catch {
		return null;
	}
	if (!frame || frame.type !== "native_run_model" || frame.run_id !== runId) {
		return null;
	}
	return typeof frame.model_id === "string" && frame.model_id.trim()
		? frame.model_id
		: undefined;
}

/**
 * Desktop transport: bridge a Tauri `Channel<string>` to the engine's `onChunk` seam. Every chunk
 * the Rust command streams over the channel is forwarded to the parser. Returns a `start` function
 * suitable for {@link driveGlobalChatStream}.
 */
export function tauriStart(
	command: string,
	args: Record<string, unknown>,
	beforeInvoke?: () => void,
) {
	return async (
		onChunk: (chunk: string) => void,
		onModel?: (modelId: string) => void,
	) => {
		// Tauri is imported lazily (mirrors use-copilot-sdk) so this module also loads on the web,
		// where the caller uses `webGlobalChatStart` instead and never reaches this path.
		const { Channel, invoke } = await import("@tauri-apps/api/core");
		beforeInvoke?.();
		const channel = new Channel<string>();
		// The run's own chat decides: its bot's auto mode, or Flux's — never the chat on screen.
		const runAutoMode = (state: GlobalChatStoreState) =>
			selectAutoMode(
				state,
				(typeof args.runId === "string"
					? state.runs[args.runId]?.conversationId
					: undefined) ??
					(typeof args.conversationId === "string"
						? args.conversationId
						: undefined),
			);
		const autoControl =
			(command === "global_chat" || command === "global_chat_resume") &&
			typeof args.runId === "string"
				? createNativeAutoModeControl({
						runId: args.runId,
						read: () => runAutoMode(useGlobalChatStore.getState()),
						subscribe: (changed) =>
							useGlobalChatStore.subscribe((state, previous) => {
								if (runAutoMode(state) !== runAutoMode(previous)) changed();
							}),
						update: (request) =>
							invoke("set_native_run_auto_mode", { ...request }),
					})
				: undefined;
		channel.onmessage = (chunk) => {
			const model = readNativeRunModel(chunk, args.runId);
			if (model !== null) {
				if (model) onModel?.(model);
				return;
			}
			if (!autoControl?.accept(chunk)) onChunk(chunk);
		};
		try {
			return await invoke(command, {
				...args,
				...(command === "global_chat"
					? { autoApprove: runAutoMode(useGlobalChatStore.getState()) }
					: {}),
				channel,
			});
		} finally {
			autoControl?.dispose();
		}
	};
}

/** Shows the bot's reaction on the user's message it answered, without an assistant bubble. */
async function applyBotReaction(
	reaction: { emoji: string; target: string },
	sessionId: string,
) {
	const store = useGlobalChatStore.getState();
	const target =
		store.messages.find((message) => message.id === reaction.target) ??
		(await globalChatDb.messages.get(reaction.target));
	if (!target || target.sessionId !== sessionId) return;
	const next = {
		...target,
		reactions: applyMessageReaction(target.reactions, reaction.emoji, "add"),
	};
	if (await persistGlobalChatMessage(next)) {
		useGlobalChatStore.getState().commitMessage(next);
	}
}

/**
 * Drive one assistant turn: parse the streamed FlowPilot protocol into the message's content +
 * plan steps, mirror it into the store's per-run `streamingMessages` view (throttled checkpoints
 * to IndexedDB),
 * and finalize into `messages` when the run ends. Safe to run detached from any component.
 */
export async function driveGlobalChatStream({
	responseMessage,
	agentSelection,
	label,
	isResume,
	inputPreview,
	sourceAttachments,
	runContext,
	start,
}: DriveOptions) {
	const store = useGlobalChatStore;
	const runId = responseMessage.id;
	const acc = createStreamAccumulator();
	let lastCheckpoint = 0;
	let streamFailure: string | undefined;
	const botReaction: { current: { emoji: string; target: string } | null } = {
		current: null,
	};
	const turnSelection = beginGlobalChatTurnSelection(runId, agentSelection);
	const runStartedAt = Date.now();
	// Stamped BEFORE the first checkpoint, not at finalize: a turn that crashes, is cancelled, or
	// never finalizes is exactly the one worth rating, and it must still say which model ran it.
	const restoredContext = responseMessage.run_context;
	responseMessage.run_context = {
		schema: RUN_CONTEXT_SCHEMA,
		provider: turnSelection.provider,
		model_id: turnSelection.selectedModelId,
		reasoning_effort: turnSelection.reasoningEffort,
		started_at_ms: runStartedAt,
		...runContext,
		// A re-attached run keeps the checkpoint's identity: its own run record is gone, so
		// `beginGlobalChatTurnSelection` above resolved against the live picker and would otherwise
		// relabel the turn with whatever model the user has selected right now.
		...restoredContext,
		resumed: Boolean(isResume) || Boolean(restoredContext?.resumed),
	};
	const owningAttachments =
		sourceAttachments ??
		(() => {
			const messages = store.getState().messages;
			for (let index = messages.length - 1; index >= 0; index -= 1) {
				const candidate = messages[index];
				if (
					candidate.sessionId === responseMessage.sessionId &&
					candidate.inner.role === IRole.User &&
					candidate.timestamp <= responseMessage.timestamp
				) {
					return [...(candidate.files ?? [])];
				}
			}
			return [];
		})();
	// Register the run BEFORE anything streams: every per-run store write (sub-agent buffers, debug
	// events, the bubble itself) is addressed by run id and is a no-op until the record exists.
	store.getState().startRun({
		runId,
		conversationId: responseMessage.sessionId,
		selection: turnSelection,
		label: label?.trim() || "Assistant turn",
		message: { ...responseMessage },
		sourceAttachments: owningAttachments,
	});
	// Desktop control is derivable from the run id alone. The web transport replaces this with an
	// SSE-addressed control once the server hands back its own run id.
	if (isTauri()) {
		registerGlobalChatRunControl(runId, tauriGlobalChatRunControl(runId));
	}
	const initialState = store.getState();
	initialState.beginDebugReport(responseMessage.id, {
		provider: turnSelection.provider,
		model: turnSelection.selectedModelId,
		reasoningEffort: turnSelection.reasoningEffort,
		inputPreview,
	});
	initialState.recordDebugEvent(responseMessage.id, {
		id: `main:${responseMessage.id}:lifecycle:start`,
		kind: "lifecycle",
		stage: isResume ? "resume_started" : "run_started",
		status: "progress",
		timestamp_ms: Date.now(),
		started_at_ms: Date.now(),
		summary: isResume
			? "Re-attaching to a previously started agent run. Earlier frontend-only milestones may be unavailable."
			: "Agent turn started.",
	});
	const debugStream = createAgentDebugStreamRecorder({
		scope: "main",
		requestId: responseMessage.id,
		record: (event) =>
			store.getState().recordDebugEvent(responseMessage.id, event),
	});

	// The engine only writes the fields IT owns. Nested sub-agent activity (plan steps, widgets,
	// attachments, usage, app refs) and the debug report are folded in by the store, per run, so a
	// concurrent turn's nested output can never leak into this bubble.
	const syncMessage = () => {
		const state = store.getState();
		// New `inner` identity per sync: snapshots in the store must not share a mutating object,
		// and MessageComponent's memo compares `inner.content` by identity.
		responseMessage.inner = { ...responseMessage.inner, content: acc.content };
		responseMessage.plan_steps = orderedSteps(acc);
		responseMessage.current_step_id = acc.currentStepId;
		responseMessage.tools = acc.currentStepId ? ["working"] : [];
		responseMessage.usage_stats =
			acc.usageStats.length > 0 ? acc.usageStats : undefined;
		state.setRunMessage(runId, { ...responseMessage });
		const now = Date.now();
		if (now - lastCheckpoint > 1_000) {
			lastCheckpoint = now;
			// Checkpoint the FOLDED bubble so a restored conversation keeps the nested output too.
			const folded = store.getState().runs[runId]?.message;
			if (folded) void persistGlobalChatMessage({ ...folded });
		}
	};

	const presentNativeOutput = createNativeStreamPresentation(runId);
	const onChunk = (chunk: string) => {
		if (presentNativeOutput(chunk)) {
			syncMessage();
			return;
		}
		for (const event of debugStream.push(chunk)) {
			applyStreamEvent(acc, event);
			if (event.type === "reply_attachment") {
				const attachment = readReplyAttachment(event.data);
				if (attachment) store.getState().addSubAttachments(runId, [attachment]);
			} else if (event.type === "reply_widget") {
				const widget = readReplyWidget(event.data);
				if (widget) store.getState().addSubWidgets(runId, [widget]);
			} else if (event.type === "call_hold") {
				const hold = readCallHoldText(event.data);
				if (hold) noteCallHold(runId, hold);
			} else if (event.type === "reaction") {
				botReaction.current = readBotReaction(event.data);
			}
		}
		syncMessage();
	};

	const onModel = (modelId: string) => {
		responseMessage.run_context = {
			...responseMessage.run_context,
			schema: RUN_CONTEXT_SCHEMA,
			provider: "bits",
			effective_model_id: modelId,
			backend_model_id: modelId,
		};
		syncMessage();
	};

	let invokeResult: unknown;
	try {
		invokeResult = await start(onChunk, onModel);
	} catch (error) {
		const normalizedProvider = normalizeAIProvider(turnSelection.provider);
		if (isAgentBackendProvider(normalizedProvider)) {
			const diagnostic = classifyAgentBackendError(normalizedProvider, error);
			if (diagnostic && shouldPersistAgentBackendDiagnostic(diagnostic)) {
				copilotBackendConnectionCoordinator.reportFailure(
					normalizedProvider,
					error,
				);
			}
		}
		// The failure rides on the message as structured data, not as an apology pasted into the
		// answer: the bubble renders it as a card with its own recovery action, and the next turn's
		// history stays free of text the model would otherwise read back as its own reply.
		const chatError = buildChatMessageError(turnSelection.provider, error);
		responseMessage.error = chatError;
		const message = `${chatError.title}: ${chatError.message}`;
		streamFailure = message;
		store.getState().recordDebugEvent(responseMessage.id, {
			id: `main:${responseMessage.id}:lifecycle:stream-error`,
			kind: "lifecycle",
			stage: "stream_error",
			status: "error",
			timestamp_ms: Date.now(),
			ended_at_ms: Date.now(),
			error: chatError.detail ?? message,
		});
		// Surface mid-stream failures even when partial content already arrived — a silent stop
		// reads as a crash. The failed step keeps the panel open.
		acc.stepOrder.push("stream-error");
		acc.steps.set("stream-error", {
			id: "stream-error",
			title:
				chatError.kind === "cancelled" ? "Response stopped" : "Stream failed",
			description: chatError.message.slice(0, 300),
			status: "failed",
			timestamp: Date.now(),
			content_offset: acc.content.length,
		});
	} finally {
		// Emit any held-back partial-tag fragment so replies ending in '<...' are not lost.
		for (const event of debugStream.flush()) {
			applyStreamEvent(acc, event);
		}
		for (const id of acc.stepOrder) {
			const step = acc.steps.get(id);
			if (step?.status === "progress") {
				acc.steps.set(id, {
					...step,
					status: streamFailure ? "failed" : "done",
				});
			}
		}
		const finalState = store.getState();

		// A resume that found no live run server-side (already GC'd) streams nothing — keep the
		// restored checkpoint intact rather than overwriting it with an empty finalized message.
		const resumeMissed =
			isResume &&
			typeof invokeResult === "object" &&
			invokeResult !== null &&
			(invokeResult as { attached?: boolean }).attached === false;

		if (resumeMissed) {
			store.getState().recordDebugEvent(responseMessage.id, {
				id: `main:${responseMessage.id}:lifecycle:resume-gap`,
				kind: "lifecycle",
				stage: "resume_gap",
				status: "error",
				timestamp_ms: Date.now(),
				error:
					"The live run was no longer available. The restored checkpoint was preserved, but frontend-only milestones after the last checkpoint may be missing.",
			});
		}
		store.getState().recordDebugEvent(responseMessage.id, {
			id: `main:${responseMessage.id}:lifecycle:finish`,
			kind: "lifecycle",
			stage: "run_finished",
			status: streamFailure || resumeMissed ? "error" : "done",
			timestamp_ms: Date.now(),
			ended_at_ms: Date.now(),
			error: streamFailure,
			summary: resumeMissed
				? "Resume did not find a live run."
				: streamFailure
					? "The agent stream ended with an error."
					: "The agent turn completed.",
		});
		const reportEvents =
			store.getState().runs[runId]?.debugReport?.events ?? [];
		const { recordedTimeout, recordedPartial, recordedError } =
			summarizeAgentDebugRootOutcomes(reportEvents);
		const debugOutcome = recordedTimeout
			? "timeout"
			: streamFailure || resumeMissed || recordedError
				? "error"
				: recordedPartial
					? "partial"
					: "ok";
		store.getState().finalizeDebugReport(responseMessage.id, {
			outcome: debugOutcome,
			terminalStage: resumeMissed
				? "resume_gap"
				: streamFailure
					? "stream_error"
					: recordedTimeout
						? "frontend_tool_timeout"
						: recordedError
							? "completed_with_errors"
							: recordedPartial
								? "completed_partial"
								: "completed",
			terminalCode: resumeMissed
				? "RUN_NOT_FOUND"
				: streamFailure
					? "STREAM_FAILED"
					: recordedTimeout
						? "FRONTEND_TOOL_TIMEOUT"
						: recordedError
							? "COMPLETED_WITH_ERRORS"
							: recordedPartial
								? "PARTIAL"
								: "OK",
			summary: resumeMissed
				? "The live run could not be resumed."
				: streamFailure
					? streamFailure
					: recordedTimeout
						? "The agent turn ended after a frontend tool timeout; late mutations were blocked."
						: recordedError
							? "The agent turn completed with one or more recorded errors."
							: recordedPartial
								? "The agent turn completed partially because an action was partial, denied, or cancelled."
								: "Agent turn completed.",
			outputPreview: acc.content,
		});

		const reactionOnly =
			!resumeMissed &&
			botReaction.current !== null &&
			acc.content.trim() === "" &&
			acc.stepOrder.length === 0;
		if (reactionOnly && botReaction.current) {
			await applyBotReaction(botReaction.current, responseMessage.sessionId);
		}

		if (!resumeMissed && !reactionOnly) {
			// A backend that returned final text without streaming any (older
			// Claude CLI without partial messages, a lagged event bus) must not
			// settle as an empty bubble — repair from the invoke result.
			const returnedMessage =
				typeof invokeResult === "object" &&
				invokeResult !== null &&
				typeof (invokeResult as { message?: unknown }).message === "string"
					? (invokeResult as { message: string }).message
					: "";
			const settledContent =
				acc.content.trim() === "" && returnedMessage.trim() !== ""
					? returnedMessage
					: acc.content;
			// Settle this run's own steps, push them through the store so the sub-agent buffers fold
			// in one last time, then read the folded bubble back as the message to commit.
			responseMessage.inner = {
				...responseMessage.inner,
				content: settledContent,
			};
			responseMessage.plan_steps = orderedSteps(acc);
			responseMessage.current_step_id = undefined;
			responseMessage.tools = [];
			responseMessage.usage_stats =
				acc.usageStats.length > 0 ? acc.usageStats : undefined;
			// The run record dies at `endRun` a few lines below, taking its steer log and start
			// time with it — fold what a reviewer needs into the message while it still exists.
			const finishedRun = store.getState().runs[runId];
			const endedAt = Date.now();
			responseMessage.run_context = {
				...(responseMessage.run_context ?? { schema: RUN_CONTEXT_SCHEMA }),
				ended_at_ms: endedAt,
				duration_ms: endedAt - (finishedRun?.startedAt ?? runStartedAt),
				outcome: debugOutcome,
				error: streamFailure,
				steer_count: finishedRun?.steers.length ?? 0,
			};
			store.getState().setRunMessage(runId, { ...responseMessage });
			const folded = store.getState().runs[runId]?.message ?? responseMessage;
			const finalized: IMessage = {
				...folded,
				plan_steps: folded.plan_steps?.map((step) =>
					step.status === "progress"
						? {
								...step,
								status: streamFailure ? ("failed" as const) : ("done" as const),
							}
						: step,
				),
			};
			store.getState().commitMessage(finalized);
			const saved = await persistGlobalChatMessage(finalized);
			if (
				saved &&
				!deletedConversations.has(finalized.sessionId) &&
				finalized.error?.kind !== "cancelled"
			) {
				const session = await globalChatDb.sessions
					.get(finalized.sessionId)
					.catch(() => undefined);
				const preview =
					joinContentText(finalized.inner.content).trim() ||
					finalized.error?.message ||
					(finalized.files.length > 0 ? "Shared an attachment" : "") ||
					(finalized.widgets?.length ? "Shared a widget" : "");
				if (preview && !deletedConversations.has(finalized.sessionId)) {
					recordChatActivity({
						target: { kind: "flowpilot", sessionId: finalized.sessionId },
						messageId: finalized.id,
						title: session?.summarization || label || "FlowPilot",
						preview,
					});
				}
			}
		}

		// A turn can end before it reaches a boundary where steering could be folded in. Recover
		// anything the backend never consumed and re-send it as its own turn — the user watched
		// that instruction get accepted, so dropping it here would be the worst outcome.
		const conversationId =
			store.getState().runs[runId]?.conversationId ?? responseMessage.sessionId;
		if (isTauri()) {
			const steers = store.getState().runs[runId]?.steers ?? [];
			void takeUnconsumedSteering(runId).then((leftovers) => {
				void clearUnconsumedSteeringLinks(runId, steers, leftovers);
				const target = currentConversationId(conversationId);
				for (const content of leftovers) {
					store.getState().enqueueMessage({ conversationId: target, content });
				}
				if (leftovers.length > 0) void drainGlobalChatQueue?.(target);
			});
		}

		// Always release the run regardless of commit vs. kept-checkpoint. endRun drops the record
		// (and with it every per-run buffer), so no explicit clearSub* calls are needed.
		store.getState().clearDebugReport(runId);
		store.getState().endRun(runId);
		clearCallHold(runId);
		emitGuideEvent("bots:reply-finished");
		unregisterGlobalChatRunControl(runId);
		clearActiveRun(runId);
		void drainGlobalChatQueue?.(conversationId);
	}
}

/**
 * Hook the chat surface installs so a finishing run pulls the next queued message. Lives here (not
 * in the component) because the run that finishes may outlive the surface that started it.
 */
type GlobalChatQueueDrain = (conversationId: string) => void | Promise<void>;

let drainGlobalChatQueue: GlobalChatQueueDrain | undefined;

export function setGlobalChatQueueDrain(drain: GlobalChatQueueDrain) {
	drainGlobalChatQueue = drain;
}

/**
 * Release the hook only if `drain` still owns the slot. The Bots tab and the docked overlay are
 * both chat surfaces and can be mounted together; without the ownership check, whichever unmounts
 * first would tear out the survivor's hook and the queue would stop draining.
 */
export function clearGlobalChatQueueDrain(drain: GlobalChatQueueDrain) {
	if (drainGlobalChatQueue === drain) drainGlobalChatQueue = undefined;
}

/**
 * Stop one in-flight turn. The bubble stays on screen and finalizes with whatever it had — a
 * cancelled turn is a partial answer, not a disappearance.
 */
export async function cancelGlobalChatRun(runId: string): Promise<boolean> {
	const store = useGlobalChatStore;
	const run = store.getState().runs[runId];
	if (!run || run.status === "cancelling") return false;
	store.getState().setRunStatus(runId, "cancelling");
	// Tear the transport down locally first so the stream stops rendering even if the backend
	// request fails; the run's own finally block still commits the partial reply.
	try {
		run.abort?.();
	} catch {
		// teardown is best-effort
	}
	const control = getGlobalChatRunControl(runId);
	if (!control) return false;
	try {
		await control.cancel();
		return true;
	} catch {
		return false;
	}
}

/**
 * Push a user instruction into a turn that is already running. The text is committed to the
 * transcript on success so the next turn's history contains what the user actually said.
 */
export async function steerGlobalChatRun(
	runId: string,
	content: string,
): Promise<boolean> {
	const trimmed = content.trim();
	if (!trimmed) return false;
	const store = useGlobalChatStore;
	const run = store.getState().runs[runId];
	if (!run || run.status !== "streaming") return false;

	const steerId = createId();
	store.getState().addRunSteer(runId, {
		id: steerId,
		content: trimmed,
		status: "pending",
		createdAt: Date.now(),
	});

	const fail = (message: string) => {
		store.getState().setRunSteerStatus(runId, steerId, "failed", message);
		return false;
	};

	const control = getGlobalChatRunControl(runId);
	if (!control) {
		return fail("This run cannot take mid-run messages.");
	}
	try {
		await control.steer(trimmed);
	} catch (error) {
		return fail(error instanceof Error ? error.message : String(error));
	}
	store.getState().setRunSteerStatus(runId, steerId, "delivered");
	// Commit it as a real user turn: the agent is acting on it, so the transcript (and therefore
	// the next turn's history) has to contain it.
	const steerMessage = makeGlobalChatMessage(
		IRole.User,
		trimmed,
		store.getState().runs[runId]?.conversationId ?? run.conversationId,
	);
	steerMessage.id = steerId;
	if (store.getState().runs[runId]) steerMessage.steered_run_id = runId;
	store.getState().appendMessage(steerMessage);
	void persistGlobalChatMessage(steerMessage);
	return true;
}

/** Unconsumed steering becomes another turn, so the finished answer does not own it. */
export async function clearUnconsumedSteeringLinks(
	runId: string,
	steers: readonly GlobalChatSteer[],
	leftovers: readonly string[],
) {
	const remaining = new Map<string, number>();
	for (const content of leftovers) {
		remaining.set(content, (remaining.get(content) ?? 0) + 1);
	}
	const ids = new Set<string>();
	// An earlier copy of the same instruction may already have been consumed.
	for (const steer of [...steers].reverse()) {
		const count = remaining.get(steer.content) ?? 0;
		if (count === 0 || steer.status === "failed") continue;
		ids.add(steer.id);
		remaining.set(steer.content, count - 1);
	}
	if (ids.size === 0) return;
	useGlobalChatStore.setState((state) => ({
		messages: state.messages.map((message) => {
			if (!ids.has(message.id) || message.steered_run_id !== runId)
				return message;
			return { ...message, steered_run_id: undefined };
		}),
	}));
	await globalChatDb.messages
		.where("id")
		.anyOf([...ids])
		.filter((message) => message.steered_run_id === runId)
		.modify((message) => {
			message.steered_run_id = undefined;
		})
		.catch(() => undefined);
}

/**
 * If responses were still streaming when the webview reloaded, re-attach to EVERY live Rust run of
 * the active conversation and keep rendering them (the generations never stopped — they just lost
 * their channels). Runs already attached in this session are skipped, so it is safe to call from
 * several mounted surfaces; a run the server has already GC'd resolves `attached: false`, leaving
 * the restored checkpoint untouched.
 */
export function resumeGlobalChatStream() {
	// Resume re-attaches to a live Rust run registry that only exists on the desktop; browser runs
	// are ephemeral (non-resumable), so this is a no-op there.
	if (!isTauri()) return;
	const state = useGlobalChatStore.getState();
	const pending = readActiveRuns().filter(
		(active) =>
			active.conversationId === state.activeConversationId &&
			// Already attached (another surface got here first, or the run never lost its channel).
			!state.runs[active.runId],
	);
	for (const active of pending) {
		const agentSelection =
			active.agentSelection ??
			Object.freeze({
				provider: state.provider,
				selectedModelId: state.selectedModelId,
				reasoningEffort: state.reasoningEffort,
			});
		const responseMessage = makeGlobalChatMessage(
			IRole.Assistant,
			"",
			active.conversationId,
		);
		// The message id IS the run id — the Rust replay rebuilds this message from the buffer, and
		// the finalized result upserts over the restored checkpoint (same id) rather than duplicating.
		responseMessage.id = active.runId;
		// Seed the live bubble from the restored checkpoint: the partial reply stays on screen
		// (instead of an empty "Thinking…" bubble) until the Rust buffer replay catches up, and the
		// original timestamp is kept so the finalized message doesn't reorder below later turns.
		const checkpoint = state.messages.find(
			(message) => message.id === active.runId,
		);
		if (checkpoint) {
			responseMessage.inner = { ...checkpoint.inner };
			responseMessage.plan_steps = checkpoint.plan_steps;
			responseMessage.current_step_id = checkpoint.current_step_id;
			responseMessage.usage_stats = checkpoint.usage_stats;
			responseMessage.files = checkpoint.files ?? [];
			responseMessage.widgets = checkpoint.widgets;
			responseMessage.main_widget = checkpoint.main_widget;
			responseMessage.app_refs = checkpoint.app_refs;
			responseMessage.flowscript_workspace = checkpoint.flowscript_workspace;
			responseMessage.timestamp = checkpoint.timestamp;
			responseMessage.run_context = checkpoint.run_context;
		}
		void driveGlobalChatStream({
			responseMessage,
			agentSelection,
			isResume: true,
			label: "Resumed turn",
			start: tauriStart("global_chat_resume", { runId: active.runId }),
		});
	}
}

/**
 * Mid-stream checkpoints persist unsettled steps — settle them so a restored message doesn't
 * render an eternal spinner when its run is long gone. A run that IS still live gets re-attached
 * right after and rebuilds the live statuses from the Rust replay buffer.
 */
export function normalizeRestoredCheckpoint(message: IMessage): IMessage {
	return {
		...message,
		current_step_id: undefined,
		tools: [],
		plan_steps: message.plan_steps?.map((step) =>
			step.status === "progress" || step.status === "planned"
				? { ...step, status: "done" as const }
				: step,
		),
	};
}

/** Bumped by every conversation restore and bot switch, so only the newest one lands. */
let conversationSwitch = 0;

/** The chat shows its loading state from here until a conversation lands or the newest switch gives up. */
function beginConversationLoading() {
	useGlobalChatStore.getState().setConversationLoading(true);
}

/** Only the newest switch ends the loading state; landing a conversation has already done so. */
function endConversationLoading(ticket: number) {
	if (ticket === conversationSwitch) {
		useGlobalChatStore.getState().setConversationLoading(false);
	}
}

/**
 * A bot chat from its inbox, newest page first, once its earlier chat has moved there; null where
 * the bot keeps its chat in the saved sessions.
 */
async function readBotTranscript(
	conversationId: string,
): Promise<IMessage[] | null> {
	const inbox = botInbox();
	if (!inbox || !isBotConversation(conversationId)) return null;
	const target = await resolveChatTarget(conversationId);
	if (!target) return null;
	const page = await loadLatest(inbox, target, conversationId);
	useBotHistoryStore.getState().show(conversationId, page, false);
	return page.messages;
}

interface Transcript {
	messages: IMessage[];
	/** The bot's chat is kept in its inbox, which couldn't be read: these are this device's copy. */
	unreached: boolean;
}

/** A conversation's saved transcript, settled for display. */
async function readSavedTranscript(
	conversationId: string,
): Promise<Transcript> {
	const fromInbox = await readBotTranscript(conversationId).catch((error) => {
		console.warn("[BotChat] Reading the inbox history failed:", error);
		return null;
	});
	if (fromInbox) return { messages: fromInbox, unreached: false };
	const restored = await globalChatDb.messages
		.where("sessionId")
		.equals(conversationId)
		.sortBy("timestamp");
	const botId = conversationBotId(conversationId);
	return {
		messages: restored.map(normalizeRestoredCheckpoint),
		unreached: botId !== null && botChatInInbox(botId),
	};
}

async function readTranscript(conversationId: string): Promise<IMessage[]> {
	return (await readSavedTranscript(conversationId)).messages;
}

interface Landing extends Transcript {
	conversationId: string;
}

/**
 * A transcript under the id its conversation answers to now. A bot chat that moved while Dexie
 * read it is read again under its new id, so the old id never comes back on screen.
 */
async function readCurrentTranscript(conversationId: string): Promise<Landing> {
	let current = currentConversationId(conversationId);
	let transcript = await readSavedTranscript(current);
	while (currentConversationId(current) !== current) {
		current = currentConversationId(current);
		transcript = await readSavedTranscript(current);
	}
	return { conversationId: current, ...transcript };
}

/** Pauses before each new read of a bot chat that would otherwise open empty. */
const OPENING_RETRY_MS = [400, 1_200] as const;

/**
 * The transcript a switch opens. A bot chat whose inbox couldn't be read and that has nothing on
 * this device is read again a few times first, so a session still being restored (a cold start
 * from a notification, a token renewing after sleep) doesn't open it empty.
 */
async function readOpeningTranscript(
	conversationId: string,
	wanted: () => boolean,
): Promise<Landing> {
	let landing = await readCurrentTranscript(conversationId);
	for (const pause of OPENING_RETRY_MS) {
		if (!landing.unreached || landing.messages.length > 0) break;
		await new Promise((resolve) => setTimeout(resolve, pause));
		if (!wanted()) break;
		landing = await readCurrentTranscript(landing.conversationId);
	}
	return landing;
}

/**
 * Bot chats that went on screen from this device's copy because their inbox couldn't be read.
 * Opening one reads it again, and while one is on screen it is retried until the inbox answers.
 */
const unreachedChats = new Set<string>();
const RECOVERY_FIRST_MS = 2_000;
const RECOVERY_MAX_MS = 300_000;
let recoveryTimer: ReturnType<typeof setTimeout> | undefined;
let recoveryDelay = RECOVERY_FIRST_MS;
let recoveryWakeups = false;

function noteReach({ conversationId, unreached }: Landing) {
	if (!unreached) {
		unreachedChats.delete(conversationId);
		return;
	}
	unreachedChats.add(conversationId);
	restartRecovery(RECOVERY_FIRST_MS);
}

function unreachedChatOnScreen(): string | null {
	const { activeConversationId } = useGlobalChatStore.getState();
	return unreachedChats.has(activeConversationId) ? activeConversationId : null;
}

/** A reply streaming in, or another conversation being read: the chat isn't touched meanwhile. */
function chatInUse(): boolean {
	const state = useGlobalChatStore.getState();
	return state.isStreaming || state.conversationLoading;
}

function scheduleRecovery(delay: number) {
	listenForRecoveryWakeups();
	clearTimeout(recoveryTimer);
	recoveryTimer = setTimeout(() => void recoverChatOnScreen(), delay);
}

/** Tries from the start again: after `delay`, then twice as long after each miss, up to 5 minutes. */
function restartRecovery(delay: number) {
	recoveryDelay = RECOVERY_FIRST_MS;
	scheduleRecovery(delay);
}

/** Coming back to the window or online tries the chat on screen again at once. */
function listenForRecoveryWakeups() {
	if (recoveryWakeups || typeof window === "undefined") return;
	recoveryWakeups = true;
	const wake = () => {
		if (unreachedChatOnScreen() !== null) restartRecovery(0);
	};
	window.addEventListener("online", wake);
	window.addEventListener("focus", wake);
}

async function recoverChatOnScreen() {
	recoveryTimer = undefined;
	const conversationId = unreachedChatOnScreen();
	if (conversationId === null) return;
	if (await landReachedChat(conversationId)) return;
	recoveryDelay = Math.min(recoveryDelay * 2, RECOVERY_MAX_MS);
	scheduleRecovery(recoveryDelay);
}

/**
 * Puts the inbox transcript of an unreached bot chat on screen once the inbox answers. True when
 * nothing is left to try: it landed, or the chat is no longer the one on screen.
 */
async function landReachedChat(conversationId: string): Promise<boolean> {
	if (chatInUse()) return false;
	const landing = await readCurrentTranscript(conversationId).catch(() => null);
	if (!landing || landing.unreached) return false;
	const state = useGlobalChatStore.getState();
	if (
		currentConversationId(state.activeConversationId) !== landing.conversationId
	)
		return true;
	if (chatInUse()) return false;
	state.loadConversation(landing.conversationId, landing.messages);
	noteReach(landing);
	if (landing.messages.length > 0)
		rememberGlobalChatConversation(landing.conversationId);
	return true;
}

/**
 * The ONE way to bring a persisted conversation back on screen — used by the mount-restore path,
 * the history popover and chat activity. Loads + normalizes the transcript, repoints the restore
 * keys, and re-attaches any of the conversation's still-live runs. A bot conversation brings its
 * bot along, since the id names it.
 *
 * With `skipIfBusy`, the load is dropped when the store picked up messages, a live run, or a
 * pending draft while Dexie was reading — mount-time restore must never clobber those.
 */
export async function restoreGlobalChatConversation(
	addressedTo: string,
	options?: { skipIfBusy?: boolean; signal?: AbortSignal },
): Promise<boolean> {
	if (options?.signal?.aborted) return false;
	const ticket = ++conversationSwitch;
	if (!options?.skipIfBusy) beginConversationLoading();
	try {
		const landing = await readCurrentTranscript(addressedTo);
		const { conversationId, messages: restored } = landing;
		if (ticket !== conversationSwitch || options?.signal?.aborted) return false;
		const state = useGlobalChatStore.getState();
		if (
			options?.skipIfBusy &&
			(restored.length === 0 ||
				state.messages.length > 0 ||
				state.isStreaming ||
				state.draft !== null)
		) {
			return false;
		}
		state.loadConversation(conversationId, restored);
		noteReach(landing);
		rememberGlobalChatConversation(conversationId);
		resumeGlobalChatStream();
		return true;
	} finally {
		endConversationLoading(ticket);
	}
}

/** Nothing on screen, nothing streaming, nothing about to be sent: a chat a reload left fresh. */
function isUntouched(state: GlobalChatStoreState) {
	return (
		state.messages.length === 0 && !state.isStreaming && state.draft === null
	);
}

/** Where switching to Flux lands, or null to stay on the Flux conversation already shown. */
function fluxTarget(): { conversationId: string; fresh: boolean } | null {
	const state = useGlobalChatStore.getState();
	const last = readLastFluxConversation();
	const canReturn = last !== null && !deletedConversations.has(last);
	if (isBotConversation(state.activeConversationId)) {
		return canReturn
			? { conversationId: last, fresh: false }
			: { conversationId: createId(), fresh: true };
	}
	// Already on Flux: only a chat a reload left fresh goes back to the last one.
	return canReturn && isUntouched(state)
		? { conversationId: last, fresh: false }
		: null;
}

/** Where a switch lands: one of a bot's chats (its main chat without `chatId`), or Flux's (see `fluxTarget`). */
function switchTarget(botId: string | null, chatId?: string | null) {
	if (botId === null) return fluxTarget();
	return {
		conversationId: currentConversationId(botConversationId(botId, chatId)),
		fresh: false,
	};
}

/**
 * A newer switch, or anything else that changed the chat since `shown` was read, wins. The chat on
 * screen moving to its bot's new id isn't such a change.
 */
function isSuperseded(ticket: number, shown: string) {
	const active = useGlobalChatStore.getState().activeConversationId;
	return (
		ticket !== conversationSwitch ||
		currentConversationId(active) !== currentConversationId(shown)
	);
}

/** Puts a conversation on screen; a Flux conversation left mid-way is where Flux picks up again. */
function showSwitchedConversation(
	left: string,
	conversationId: string,
	messages: IMessage[],
) {
	const state = useGlobalChatStore.getState();
	if (!isBotConversation(left) && state.messages.length > 0) {
		rememberGlobalChatConversation(left);
	}
	state.loadConversation(conversationId, messages);
	if (messages.length > 0) rememberGlobalChatConversation(conversationId);
	resumeGlobalChatStream();
}

/**
 * A deleted chat can't be written to: it gives way to Flux's when on screen, a reload no longer
 * restores it and its queued sends are dropped. The saved rows stay, hidden like every bot chat.
 */
export async function forgetChatSession(conversationId: string): Promise<void> {
	try {
		if (sessionStorage.getItem(LAST_CONVERSATION_KEY) === conversationId) {
			sessionStorage.removeItem(LAST_CONVERSATION_KEY);
		}
	} catch {
		// restore pointers are best-effort
	}
	removeChatActivity({ kind: "flowpilot", sessionId: conversationId });
	unreachedChats.delete(conversationId);
	useBotHistoryStore.getState().forget(conversationId);
	const botId = conversationBotId(conversationId);
	if (botId && !conversationChatId(conversationId)) forgetBotTarget(botId);
	const state = useGlobalChatStore.getState();
	state.clearQueue(conversationId);
	if (state.activeConversationId === conversationId) {
		await switchGlobalChatBot(null);
	}
}

/** A deleted bot can't answer: its main chat, and whichever of its chats is on screen, are forgotten. */
export async function forgetBotChat(botId: string): Promise<void> {
	const active = useGlobalChatStore.getState().activeConversationId;
	if (conversationBotId(active) === botId && conversationChatId(active)) {
		await forgetChatSession(active);
	}
	await forgetChatSession(botConversationId(botId));
}

/** The bot chat on screen reads again when opened if it shows this device's copy for lack of its inbox. */
function readsAgain(conversationId: string): boolean {
	return (
		unreachedChats.has(conversationId) &&
		!useGlobalChatStore.getState().isStreaming
	);
}

/**
 * Show a bot's chat. A bot opens its main chat, or with `chatId` the further chat kept in that inbox
 * conversation; Flux (`null`) returns to its own last conversation in this tab, or a fresh one.
 * Runs keep streaming in the conversation they started in, and the newest switch wins.
 */
export async function switchGlobalChatBot(
	botId: string | null,
	options?: { signal?: AbortSignal; chatId?: string | null },
): Promise<void> {
	if (options?.signal?.aborted) return;
	const ticket = ++conversationSwitch;
	const shown = useGlobalChatStore.getState().activeConversationId;
	const target = switchTarget(botId, options?.chatId);
	try {
		if (
			!target ||
			(target.conversationId === shown && !readsAgain(target.conversationId))
		)
			return;
		let landing: Landing = {
			conversationId: target.conversationId,
			messages: [],
			unreached: false,
		};
		if (!target.fresh) {
			beginConversationLoading();
			const wanted = () =>
				!isSuperseded(ticket, shown) && !options?.signal?.aborted;
			landing = await readOpeningTranscript(
				target.conversationId,
				wanted,
			).catch(() => ({
				conversationId: currentConversationId(target.conversationId),
				messages: [],
				unreached: botId !== null && botChatInInbox(botId),
			}));
		}
		if (isSuperseded(ticket, shown) || options?.signal?.aborted) return;
		showSwitchedConversation(
			currentConversationId(shown),
			landing.conversationId,
			landing.messages,
		);
		noteReach(landing);
	} finally {
		endConversationLoading(ticket);
	}
}
