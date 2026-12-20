import type {
	CanvasSettings,
	SurfaceComponent,
} from "../../components/a2ui/types";
import type {
	IBoard,
	IConnectionMode,
	IExecutionMode,
	IExecutionStage,
	IGenericCommand,
	IIntercomEvent,
	ILog,
	ILogLevel,
	ILogMetadata,
	ILogQuery,
	INode,
	IRunContext,
	IRunLogSummary,
	IRunPayload,
	IVersionType,
} from "../../lib";
import type { IJwks, IRealtimeAccess } from "../../lib";
import type { IBoardAssessment } from "../../lib/board-assessment";
import type { BoardFormatCapabilities } from "../../lib/board-format";
import type { FlowVersionState } from "../../lib/device-management/hub/endpoints";
import type { FlowScriptApplyOrigin } from "../../lib/flowscript-apply-failure";
import type { IFlowScriptChanges } from "../../lib/flowscript/changes";
import type {
	BoardEditJob,
	BoardEditJobDeliveryClaim,
	BoardEditJobResolution,
	ChatImage,
	CopilotScope,
	CopilotToolContext,
	FlowIrCommitDisposition,
	FlowIrCommitDispositionResult,
	FlowIrCommitToken,
	UIActionContext,
	UnifiedChatMessage,
	UnifiedCopilotResponse,
} from "../../lib/schema/copilot";
import type {
	IBoardSummary,
	IBoardSummaryInclude,
	IBoardVariables,
} from "../../lib/schema/flow/board-summary";
import type { IBoardVersionInfo } from "../../lib/schema/flow/board-version";
import type { BoardCommand } from "../../lib/schema/flow/copilot";
import type { IElementDemand } from "../../lib/schema/flow/element-demand";
import type {
	IOAuthRequirement,
	IPrerunBoardResponse,
	IRuntimeVariable,
} from "./types";

export interface IApplyFlowScriptResponse {
	commands: IGenericCommand[];
	board_commands: BoardCommand[];
	/** Non-blocking source repairs; reload canonical FlowScript when present. */
	corrections?: string[];
	/** Non-blocking lint findings for the submitted source. */
	warnings?: string[];
	diagnostics: string[];
	/** Positioned diagnostics for the exact submitted source, when supported by the host. */
	structured_diagnostics?: IFlowScriptStructuredDiagnostic[];
	/** Aggregate-only authoritative count after the host refreshes the applied board. */
	final_board_node_count?: number;
	/** What the apply changed on the board; absent when nothing applied. */
	changes?: IFlowScriptChanges;
}

export interface IApplyFlowIrCommitResponse extends IApplyFlowScriptResponse {
	status: "applied" | "stale" | "error";
	code?: string;
	message: string;
	/** Exact native graph content after this batch, unchanged on receipt replay. */
	persisted_board_fingerprint?: string;
	/** True when native Apply returned a persisted receipt without mutating now. */
	replayed?: boolean;
	/** True only after durable remote/outbox sync and idempotent renderer history recording. */
	delivery_complete?: boolean;
}

export interface IFlowIrCommitReadback {
	app_id: string;
	board_id: string;
	graph_fingerprint: string;
	/** Original fingerprint algorithm for receipts issued before version 2. */
	legacy_graph_fingerprint?: string;
	flowscript: string;
}

export interface IFlowScriptDiagnostic {
	message: string;
	/** 1-based line number. */
	line: number;
	/** 1-based column number. */
	col: number;
	severity: "error" | "warning";
}

export interface IFlowScriptSourcePosition {
	/** 1-based line number. */
	line: number;
	/** 1-based Unicode scalar column, converted to UTF-16 for editor locations. */
	column: number;
	/** UTF-8 byte offset in the submitted source. */
	offset?: number;
}

export interface IFlowScriptSourceSpan {
	start: IFlowScriptSourcePosition;
	end: IFlowScriptSourcePosition;
}

/** Semantic validation metadata shared by Apply and reconcile preview. */
export interface IFlowScriptStructuredDiagnostic {
	id: string;
	message: string;
	code?: string;
	phase?: string;
	source_span?: IFlowScriptSourceSpan;
	/** True when the source span identifies the failing site rather than a candidate. */
	source_span_is_exact?: boolean;
	spans?: IFlowScriptSourceSpan[];
	additional_sites?: number;
	ast_path?: string;
	scope?: string;
	expected?: string;
	actual?: string;
	declaration?: string;
	pin?: string;
	fix?: {
		summary: string;
		declaration_search?: string;
		catalog_declarations?: string[];
		companion_declarations?: string[];
	};
	caused_by?: string;
	occurrences?: number;
	related_messages?: string[];
}

export interface ICheckFlowScriptReconcileResponse {
	parse_valid: boolean;
	reconcile_valid: boolean;
	idempotent: boolean;
	command_count: number;
	/** The reconciled command plan (apply-preview UI); empty when parse/compile failed. */
	board_commands?: BoardCommand[];
	corrections: string[];
	/** Non-blocking lint findings; they do not affect reconcile_valid. */
	warnings?: string[];
	diagnostics: string[];
	/** Positioned diagnostics for the exact submitted source, when supported by the host. */
	structured_diagnostics?: IFlowScriptStructuredDiagnostic[];
	/** What applying the source would change, measured on a scratch copy of the board. */
	changes?: IFlowScriptChanges;
}

/** A selection-scoped FlowScript render plus the anchors a scoped apply must be limited to. */
export interface IScopedFlowScriptResponse {
	flowscript: string;
	/** Anchors (event entry node id / function layer id) of the rendered events/functions. */
	scope_anchors: string[];
}

/** Pre-run facts of one board revision: prerun, consent, OAuth and package checks need nothing else. */
export interface IBoardRunRequirements {
	runtime_variables: IRuntimeVariable[];
	oauth_requirements: IOAuthRequirement[];
	/** A node only runs on this device (computer automation), so the run needs RPA consent. */
	requires_local_execution: boolean;
	execution_mode: IExecutionMode;
	wasm_package_ids: string[];
	wasm_package_permissions: Record<string, string[]>;
	instantiates_widgets: boolean;
	/** The board has runtime-configured or secret variables a local run may have to ask for. */
	has_prompt_variables?: boolean;
}

export interface IBoardRunRequirementsOptions {
	/** Read the board as held locally, without first pulling a newer hub revision. */
	readonly skipHubRefresh?: boolean;
}

export interface IExecuteBoardOptions {
	/**
	 * The caller shows this board live-synced (the editor), so the run uses the board as the user
	 * sees it instead of waiting on a hub refresh first.
	 */
	readonly liveBoard?: boolean;
}

/** One queued batch, described well enough for a user to decide whether to discard it. */
export interface IBoardSyncQueueEntry {
	commandId: string;
	createdAt: string;
	commandCount: number;
	/** The server already accepted part of this batch. */
	partiallyDelivered: boolean;
	blockedReason?: string;
	failedAttempts?: number;
	lastFailureStatus?: number;
	lastFailureMessage?: string;
	/** Why this batch cannot drain through the currently signed-in account/Hub. */
	ownershipMismatch?: string;
	remoteProfileId?: string;
	remoteHub?: string;
}

export interface IBoardSyncStatus {
	/** False on backends without an offline queue — the UI hides itself entirely. */
	supported: boolean;
	pendingBatches: number;
	blockedBatches: number;
	partiallyDeliveredBatches: number;
	/** Set when at least one queued batch belongs to another account, profile or Hub. */
	ownershipMismatch?: string;
	entries: IBoardSyncQueueEntry[];
}

export interface IBoardServerResetResult {
	board: IBoard;
	discardedBatches: number;
	/** Batches pushed to the server before anything was discarded. */
	pushedBatches: number;
}

/**
 * Optional hooks for board mutations.
 *
 * `onBoard` receives the board as it stands after the mutation when the backend obtained it in
 * the same round trip (the sync tail of a merged apply, applied onto the held revision). A caller
 * that gets it can hand it to the query cache and skip its refetch; a backend that cannot produce
 * it simply never calls back and the caller refetches as before.
 */
export interface IBoardMutationOptions {
	onBoard?: (board: IBoard) => void;
}

export interface IBoardState {
	getBoardFormat?(appId: string): Promise<BoardFormatCapabilities>;
	/**
	 * Every board of the app **in full**, graph included. Roughly a megabyte of JSON per
	 * medium board, so only reach for this when the nodes themselves are needed.
	 * @deprecated Use `getBoardSummaries` for lists, names, counts and pages, or
	 * `getBoardVariables` for variables.
	 */
	getBoards(appId: string): Promise<IBoard[]>;
	/**
	 * Board metadata, counts and pages for every board of the app, served from a database cache.
	 * `include: ["node_types"]` adds distinct node types and entry nodes, `["metrics"]` the
	 * structural metrics and `["assessment"]` the governance assessment.
	 */
	getBoardSummaries(
		appId: string,
		include?: IBoardSummaryInclude[],
	): Promise<IBoardSummary[]>;
	/**
	 * List boards from the app's authoritative store. Read failures propagate and this call never
	 * repairs, caches, or falls back to another store.
	 */
	getBoardSummariesAuthoritative(
		appId: string,
		include?: IBoardSummaryInclude[],
	): Promise<IBoardSummary[]>;
	/**
	 * The governance assessment of the live board: findings over what its nodes do with data,
	 * judged against the app's context. Hosted apps assess on the server; local apps on the
	 * device, without registry or run context.
	 */
	getBoardAssessment(appId: string, boardId: string): Promise<IBoardAssessment>;
	/** Every board's variables (secret values stripped) without the boards themselves. */
	getBoardVariables(appId: string): Promise<IBoardVariables[]>;
	getCatalog(appId: string): Promise<INode[]>;
	getBoard(
		appId: string,
		boardId: string,
		version?: [number, number, number],
		forceFresh?: boolean,
	): Promise<IBoard>;
	/** Read exactly one board revision from the authoritative store without cache repair. */
	getBoardAuthoritative(
		appId: string,
		boardId: string,
		version?: [number, number, number],
	): Promise<IBoard>;
	/**
	 * Read one board for background analysis without opening it: no editor registry entry and no
	 * sync cache keeps it alive afterwards. Hosts without it fall back to `getBoard`.
	 */
	getBoardSnapshot?(appId: string, boardId: string): Promise<IBoard>;
	/**
	 * List boards for background analysis without side effects: unlike `getBoardSummaries`, a host
	 * never hydrates remote boards from here. The desktop lists only what is already on the device.
	 */
	getBoardSummariesSnapshot?(appId: string): Promise<IBoardSummary[]>;

	// Realtime collaboration
	getRealtimeAccess(appId: string, boardId: string): Promise<IRealtimeAccess>;
	getRealtimeJwks(appId: string, boardId: string): Promise<IJwks>;
	createBoardVersion(
		appId: string,
		boardId: string,
		versionType: IVersionType,
	): Promise<[number, number, number]>;
	getBoardVersions(
		appId: string,
		boardId: string,
	): Promise<[number, number, number][]>;
	/** The published snapshot equal to the saved draft, and the newest published snapshot. */
	getBoardVersionCurrent?(
		appId: string,
		boardId: string,
	): Promise<FlowVersionState>;
	/**
	 * Published versions with when and by whom each was published, newest first. Publisher
	 * and timestamp are best effort: older versions may only carry the storage timestamp.
	 */
	getBoardVersionInfos?(
		appId: string,
		boardId: string,
	): Promise<IBoardVersionInfo[]>;
	deleteBoard(appId: string, boardId: string): Promise<void>;
	// [AppId, BoardId, BoardName]
	getOpenBoards(): Promise<[string, string, string][]>;
	getBoardSettings(): Promise<IConnectionMode>;
	ensureAppPackagesInstalledForExecution?(
		appId: string,
		requirements?: IBoardRunRequirements,
	): Promise<void>;
	/**
	 * What a local run must check before dispatch, derived by the host from the board it will run,
	 * so the board itself never crosses the bridge. Throws when this device cannot read the board.
	 */
	getBoardRunRequirements?(
		appId: string,
		boardId: string,
		version?: [number, number, number],
		options?: IBoardRunRequirementsOptions,
	): Promise<IBoardRunRequirements>;

	/** Undelivered local edits for one board. Absent on backends without an offline queue. */
	getBoardSyncStatus?(
		appId: string,
		boardId: string,
	): Promise<IBoardSyncStatus>;
	retryOfflineSync?(
		appId: string,
		boardId: string,
	): Promise<{ pushedBatches: number; remainingBatches: number }>;
	/**
	 * Take the server's board as authoritative.
	 *
	 * Delivers whatever the queue can still deliver first. Batches the server refuses are only
	 * dropped with `discardQueuedEdits`; without it this rejects rather than destroying an edit.
	 */
	resetBoardFromServer?(
		appId: string,
		boardId: string,
		options: { discardQueuedEdits: boolean },
	): Promise<IBoardServerResetResult>;
	/** Batches removed by earlier resets, for export before they are pruned. */
	exportBoardSyncArchive?(appId: string, boardId: string): Promise<unknown[]>;

	executeBoard(
		appId: string,
		boardId: string,
		payload: IRunPayload,
		streamState?: boolean,
		eventId?: (id: string) => void,
		cb?: (event: IIntercomEvent[]) => void,
		skipConsentCheck?: boolean,
		options?: IExecuteBoardOptions,
	): Promise<ILogMetadata | undefined>;

	executeBoardRemote?(
		appId: string,
		boardId: string,
		payload: IRunPayload,
		streamState?: boolean,
		eventId?: (id: string) => void,
		cb?: (event: IIntercomEvent[]) => void,
	): Promise<ILogMetadata | undefined>;

	listRuns(
		appId: string,
		boardId: string,
		nodeId?: string,
		from?: number,
		to?: number,
		status?: ILogLevel,
		lastMeta?: ILogMetadata,
		offset?: number,
		limit?: number,
		/** Load per-node activity summaries (heatmap only — extra query). */
		includeNodes?: boolean,
		/**
		 * Return only the columns an aggregate needs, leaving `payload` empty and
		 * `nodes` null. `payload` carries the run's whole serialized input, so a
		 * listing that only counts and times runs should always set this.
		 */
		summaryOnly?: boolean,
	): Promise<ILogMetadata[]>;
	/**
	 * The recorded input of one run, for Re-Run. Listings leave `payload` empty, so the replay
	 * input comes from the run's payload sidecar; `undefined` when the run recorded none.
	 */
	getRunPayload?(
		appId: string,
		boardId: string,
		runId: string,
	): Promise<object | undefined>;
	queryRun(
		logMeta: ILogMetadata,
		query: string,
		offset?: number,
		limit?: number,
	): Promise<ILog[]>;
	/** One page of a run's logs, oldest first, matching a structured filter. */
	queryRunLogs(
		logMeta: ILogMetadata,
		query: ILogQuery,
		offset: number,
		limit: number,
	): Promise<ILog[]>;
	countRunLogs(logMeta: ILogMetadata, query: ILogQuery): Promise<number>;
	/** Per-level and per-node counts plus repeat groups; `null` when the run has no logs. */
	getRunLogSummary(logMeta: ILogMetadata): Promise<IRunLogSummary | null>;

	/**
	 * Replay the inverse of a recorded batch. A backend that can hand back the resulting board
	 * (the desktop's local sync tail) reports it through `options.onBoard`, sparing the refetch.
	 */
	undoBoard(
		appId: string,
		boardId: string,
		commands: IGenericCommand[],
		options?: IBoardMutationOptions,
	): Promise<void>;
	redoBoard(
		appId: string,
		boardId: string,
		commands: IGenericCommand[],
		options?: IBoardMutationOptions,
	): Promise<void>;

	upsertBoard(
		appId: string,
		boardId: string,
		name: string,
		description: string,
		logLevel: ILogLevel,
		stage: IExecutionStage,
		executionMode?: IExecutionMode,
		template?: IBoard,
	): Promise<void>;

	closeBoard(boardId: string): Promise<void>;

	executeCommand(
		appId: string,
		boardId: string,
		command: IGenericCommand,
		options?: IBoardMutationOptions,
	): Promise<IGenericCommand>;

	executeCommands(
		appId: string,
		boardId: string,
		commands: IGenericCommand[],
		options?: IBoardMutationOptions,
	): Promise<IGenericCommand[]>;

	/**
	 * Apply FlowScript source back onto the board.
	 *
	 * Applying a **module file** (see {@link IBoardState.getFlowScriptFile}) is a three-part
	 * contract, and all three must agree or the reconcile diff deletes what the file never
	 * rendered: pass that file's `scopeAnchors`, `currentLayer` = the module layer id, and
	 * `module` = the same layer id. `main` passes neither `module` nor a module `currentLayer`.
	 */
	applyFlowScript(
		appId: string,
		boardId: string,
		flowscript: string,
		currentLayer?: string,
		catalogNodes?: INode[],
		allowDeletions?: boolean,
		/** Defaults to "editor"; FlowPilot's own applies must pass "agent". */
		origin?: FlowScriptApplyOrigin,
		/**
		 * Anchors from a scoped `getFlowScriptScoped` render, or from the rendered file of a
		 * `getFlowScriptFile` call. When set, board events/functions outside these anchors are
		 * invisible to the reconcile diff, so the partial document never deletes what it did
		 * not render.
		 */
		scopeAnchors?: string[],
		/**
		 * Identity of the file being applied: the module layer id whose file this text is.
		 * Omitted (or undefined) for `main`, which is the board root.
		 */
		module?: string,
	): Promise<IApplyFlowScriptResponse>;

	/** Render the board as FlowScript source text (anchored by default for stable round-trips). */
	getFlowScript(
		appId: string,
		boardId: string,
		version?: [number, number, number],
		anchors?: boolean,
	): Promise<string>;

	/**
	 * Render an in-memory board, such as a stored version snapshot, as FlowScript. `board.id`
	 * must equal `boardId`. Anchors default to on.
	 */
	renderFlowScript?(
		appId: string,
		boardId: string,
		board: IBoard,
		anchors?: boolean,
	): Promise<string>;

	/** Render an exact authoritative board revision without consulting or updating local caches. */
	getFlowScriptAuthoritative(
		appId: string,
		boardId: string,
		version?: [number, number, number],
		anchors?: boolean,
	): Promise<string>;

	/**
	 * Render exactly one virtual FlowScript file of the board: `"main"` (the root — globals,
	 * interfaces and every root-level event/function, module bodies excluded) or a module layer
	 * id (that module's own sections, unwrapped and without the variable block; globals stay in
	 * `main`). Interfaces are repeated in every file, and calls into another module are rendered
	 * qualified (`checkout::payments::helper(…)`).
	 *
	 * Apply the edited text back through `applyFlowScript` with the returned `scope_anchors`,
	 * `currentLayer` = the module layer id and `module` = the same id, so everything the file
	 * did not render stays untouched. Optional — present where the backend renders per file;
	 * without it the panel silently stays on the whole-board render.
	 */
	getFlowScriptFile?(
		appId: string,
		boardId: string,
		/** `"main"` or a module layer id. */
		file: string,
		anchors?: boolean,
	): Promise<IScopedFlowScriptResponse>;

	/**
	 * Render only the board slice containing `nodeIds`: the events/functions holding the
	 * selection, every function they reference, and all variables/interfaces. Apply the edited
	 * text back through `applyFlowScript` with the returned `scope_anchors` so the unrendered
	 * rest of the board is never treated as deleted. Optional — present where the backend
	 * supports selection-scoped editing.
	 */
	getFlowScriptScoped?(
		appId: string,
		boardId: string,
		nodeIds: string[],
		anchors?: boolean,
	): Promise<IScopedFlowScriptResponse>;

	/**
	 * Canonically format FlowScript text (`render(parse(text))`). Pure and non-mutating; rejects
	 * on a parse error so the editor keeps the unformatted source. Optional — present where a
	 * native/remote formatter exists.
	 */
	formatFlowScript?(
		appId: string,
		boardId: string,
		flowscript: string,
		anchors?: boolean,
	): Promise<string>;

	/**
	 * Authoritative parse-only FlowScript validation via the native (Rust) parser, returning
	 * positioned diagnostics. Non-mutating, safe to call while typing. Optional — only present
	 * where a native parser exists (Flow-Like Studio / desktop); elsewhere the editor relies on
	 * the client-side structural linter.
	 */
	lintFlowScript?(flowscript: string): Promise<IFlowScriptDiagnostic[]>;

	/**
	 * Compile FlowScript against the authoritative live board and app-scoped catalog without
	 * applying it. Desktop-only; intended for post-generation validation and diagnostics.
	 */
	checkFlowScriptReconcile?(
		appId: string,
		boardId: string,
		flowscript: string,
		/** Anchors from a scoped render; limits the compile diff exactly like a scoped apply. */
		scopeAnchors?: string[],
		/** The module layer id this text is the file of; undefined for `main`. Mirrors apply. */
		module?: string,
	): Promise<ICheckFlowScriptReconcileResponse>;

	getExecutionElements(
		appId: string,
		boardId: string,
		pageId: string,
		wildcard?: boolean,
		version?: [number, number, number],
	): Promise<Record<string, unknown>>;

	/**
	 * The element selectors a board reads, from its prerun manifest. Rejects when the demand
	 * cannot be fetched; callers then fall back to sending the full element map.
	 */
	getElementDemand?(
		appId: string,
		boardId: string,
		version?: [number, number, number],
	): Promise<IElementDemand>;

	/** Unified copilot chat that can handle board, UI, or both */
	copilot_chat(
		scope: CopilotScope,
		board: IBoard | null,
		catalogNodes: INode[] | undefined,
		selectedNodeIds: string[],
		currentSurface: SurfaceComponent[] | null,
		/**
		 * The surface's persisted canvasSettings, customCss included. The UI specialist can only
		 * edit an existing stylesheet if it can read it — emit_ui replaces customCss wholesale, so
		 * without this it overwrites a design system it never saw.
		 */
		currentCanvasSettings: CanvasSettings | null,
		selectedComponentIds: string[],
		userPrompt: string,
		history: UnifiedChatMessage[],
		requestImages?: ChatImage[],
		onToken?: (token: string) => void,
		modelId?: string,
		reasoningEffort?: string,
		token?: string,
		runContext?: IRunContext,
		actionContext?: UIActionContext,
		/**
		 * Sub-agent run spawned while another copilot session is mid-turn (e.g. the global
		 * assistant's flowpilot_board). Agent-CLI backends use this to isolate the run in its
		 * own CLI process — the copilot CLI serializes requests within one process.
		 */
		nested?: boolean,
		/**
		 * Read-only sub-run (flowpilot_board explain): the board copilot answers a question about
		 * the board and emits no edits. Keeps it out of workflow-edit mode so its answer is streamed
		 * and returned instead of being coerced into producing (and failing to produce) an edit.
		 */
		readOnly?: boolean,
		/** Scope nested runtime tools to the delegated app/board. */
		toolContext?: CopilotToolContext,
		/** Stable invocation id used for cooperative cancellation of a long-running native chat. */
		requestId?: string,
		/** Immutable user-authored request, excluding host mode/run-context wrappers. */
		rawUserPrompt?: string,
		/** App owning this copilot surface; omitted for global/user-only chat. */
		appId?: string,
	): Promise<UnifiedCopilotResponse>;

	/** Best-effort cooperative cancellation; desktop providers may terminate their child process. */
	cancelCopilotChat?(requestId: string): Promise<void>;

	/** Resolve the native compiled workflow review reservation around Apply/Dismiss. */
	flowIrCommitDisposition?(
		token: FlowIrCommitToken,
		disposition: FlowIrCommitDisposition,
	): Promise<FlowIrCommitDispositionResult>;

	/** Atomically CAS-check and apply the exact batch retained by a compiled workflow token. */
	applyFlowIrCommit?(
		appId: string,
		token: FlowIrCommitToken,
		/** Stable native job id used to deduplicate renderer/server receipt replay. */
		deliveryId?: string,
	): Promise<IApplyFlowIrCommitResponse>;

	/** Read the native saved graph directly, bypassing registered boards and renderer caches. */
	readFlowIrCommitBoard?(
		appId: string,
		boardId: string,
	): Promise<IFlowIrCommitReadback>;

	/** Create/recover a provider-neutral host review for an exact compiled workflow batch. */
	createBoardEditJob?(
		appId: string,
		requestId: string | undefined,
		token: FlowIrCommitToken,
	): Promise<BoardEditJob>;

	/** Rehydrate unresolved reviews after a panel navigation or renderer reload. */
	listBoardEditJobs?(
		appId?: string,
		boardId?: string,
		includeTerminal?: boolean,
	): Promise<BoardEditJob[]>;

	/** Read one native review job, primarily for idempotent resolution polling. */
	getBoardEditJob?(jobId: string): Promise<BoardEditJob | undefined>;

	/**
	 * Apply or deny the exact retained batch owned by the native job. `destructivePreapproved`
	 * reports that the user already accepted the destructive review here (approval card or auto
	 * mode), so the host skips its duplicate confirmation without relaxing any batch check.
	 */
	resolveBoardEditJob?(
		jobId: string,
		approved: boolean,
		destructivePreapproved?: boolean,
	): Promise<BoardEditJobResolution>;

	/** Claim one renderer delivery of an already-applied native receipt. */
	claimBoardEditJobDelivery?(jobId: string): Promise<BoardEditJobDeliveryClaim>;

	/** Mark renderer sync/history replay complete for the exact delivery lease. */
	ackBoardEditJobDelivery?(
		jobId: string,
		deliveryLeaseId: string,
	): Promise<BoardEditJob>;

	/** Pre-run analysis: get required runtime variables and OAuth for a board */
	prerunBoard?(
		appId: string,
		boardId: string,
		version?: [number, number, number],
	): Promise<IPrerunBoardResponse>;
}
