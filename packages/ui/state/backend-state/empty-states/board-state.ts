import type {
	IApplyFlowScriptResponse,
	IBoard,
	IBoardMutationOptions,
	IBoardState,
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
} from "../../../";
import type { IJwks, IRealtimeAccess } from "../../../";
import type {
	CanvasSettings,
	SurfaceComponent,
} from "../../../components/a2ui/types";
import type { IBoardAssessment } from "../../../lib/board-assessment";
import type { FlowScriptApplyOrigin } from "../../../lib/flowscript-apply-failure";
import type {
	ChatImage,
	CopilotScope,
	UIActionContext,
	UnifiedChatMessage,
	UnifiedCopilotResponse,
} from "../../../lib/schema/copilot";
import type {
	IBoardSummary,
	IBoardSummaryInclude,
	IBoardVariables,
} from "../../../lib/schema/flow/board-summary";

export class EmptyBoardState implements IBoardState {
	getBoards(appId: string): Promise<IBoard[]> {
		throw new Error("Method not implemented.");
	}
	getBoardSummaries(
		appId: string,
		include?: IBoardSummaryInclude[],
	): Promise<IBoardSummary[]> {
		throw new Error("Method not implemented.");
	}
	getBoardSummariesAuthoritative(
		appId: string,
		include?: IBoardSummaryInclude[],
	): Promise<IBoardSummary[]> {
		throw new Error("Method not implemented.");
	}
	getBoardAssessment(
		appId: string,
		boardId: string,
	): Promise<IBoardAssessment> {
		throw new Error("Method not implemented.");
	}
	getBoardVariables(appId: string): Promise<IBoardVariables[]> {
		throw new Error("Method not implemented.");
	}
	getCatalog(appId: string): Promise<INode[]> {
		throw new Error("Method not implemented.");
	}
	getBoard(
		appId: string,
		boardId: string,
		version?: [number, number, number],
		forceFresh?: boolean,
	): Promise<IBoard> {
		throw new Error("Method not implemented.");
	}
	getBoardAuthoritative(
		appId: string,
		boardId: string,
		version?: [number, number, number],
	): Promise<IBoard> {
		throw new Error("Method not implemented.");
	}
	getRealtimeAccess(appId: string, boardId: string): Promise<IRealtimeAccess> {
		throw new Error("Method not implemented.");
	}
	getRealtimeJwks(appId: string, boardId: string): Promise<IJwks> {
		throw new Error("Method not implemented.");
	}
	createBoardVersion(
		appId: string,
		boardId: string,
		versionType: IVersionType,
	): Promise<[number, number, number]> {
		throw new Error("Method not implemented.");
	}
	getBoardVersions(
		appId: string,
		boardId: string,
	): Promise<[number, number, number][]> {
		throw new Error("Method not implemented.");
	}
	deleteBoard(appId: string, boardId: string): Promise<void> {
		throw new Error("Method not implemented.");
	}
	getOpenBoards(): Promise<[string, string, string][]> {
		throw new Error("Method not implemented.");
	}
	getBoardSettings(): Promise<IConnectionMode> {
		throw new Error("Method not implemented.");
	}
	executeBoard(
		appId: string,
		boardId: string,
		payload: IRunPayload,
		streamState?: boolean,
		eventId?: (id: string) => void,
		cb?: (event: IIntercomEvent[]) => void,
		skipConsentCheck?: boolean,
	): Promise<ILogMetadata | undefined> {
		throw new Error("Method not implemented.");
	}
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
		includeNodes?: boolean,
	): Promise<ILogMetadata[]> {
		throw new Error("Method not implemented.");
	}
	getRunPayload(
		appId: string,
		boardId: string,
		runId: string,
	): Promise<object | undefined> {
		return Promise.resolve(undefined);
	}
	queryRun(
		logMeta: ILogMetadata,
		query: string,
		offset?: number,
		limit?: number,
	): Promise<ILog[]> {
		throw new Error("Method not implemented.");
	}
	queryRunLogs(
		logMeta: ILogMetadata,
		query: ILogQuery,
		offset: number,
		limit: number,
	): Promise<ILog[]> {
		throw new Error("Method not implemented.");
	}
	countRunLogs(logMeta: ILogMetadata, query: ILogQuery): Promise<number> {
		throw new Error("Method not implemented.");
	}
	getRunLogSummary(logMeta: ILogMetadata): Promise<IRunLogSummary | null> {
		throw new Error("Method not implemented.");
	}
	undoBoard(
		appId: string,
		boardId: string,
		commands: IGenericCommand[],
		options?: IBoardMutationOptions,
	): Promise<void> {
		throw new Error("Method not implemented.");
	}
	redoBoard(
		appId: string,
		boardId: string,
		commands: IGenericCommand[],
		options?: IBoardMutationOptions,
	): Promise<void> {
		throw new Error("Method not implemented.");
	}
	upsertBoard(
		appId: string,
		boardId: string,
		name: string,
		description: string,
		logLevel: ILogLevel,
		stage: IExecutionStage,
		executionMode?: IExecutionMode,
		template?: IBoard,
	): Promise<void> {
		throw new Error("Method not implemented.");
	}
	closeBoard(boardId: string): Promise<void> {
		throw new Error("Method not implemented.");
	}
	executeCommand(
		appId: string,
		boardId: string,
		command: IGenericCommand,
		options?: IBoardMutationOptions,
	): Promise<IGenericCommand> {
		throw new Error("Method not implemented.");
	}
	executeCommands(
		appId: string,
		boardId: string,
		commands: IGenericCommand[],
		options?: IBoardMutationOptions,
	): Promise<IGenericCommand[]> {
		throw new Error("Method not implemented.");
	}

	applyFlowScript(
		appId: string,
		boardId: string,
		flowscript: string,
		currentLayer?: string,
		catalogNodes?: INode[],
		allowDeletions?: boolean,
		origin?: FlowScriptApplyOrigin,
		scopeAnchors?: string[],
		module?: string,
	): Promise<IApplyFlowScriptResponse> {
		throw new Error("Method not implemented.");
	}

	getFlowScript(
		appId: string,
		boardId: string,
		version?: [number, number, number],
		anchors?: boolean,
	): Promise<string> {
		throw new Error("Method not implemented.");
	}

	getFlowScriptAuthoritative(
		appId: string,
		boardId: string,
		version?: [number, number, number],
		anchors?: boolean,
	): Promise<string> {
		throw new Error("Method not implemented.");
	}

	getExecutionElements(
		appId: string,
		boardId: string,
		pageId: string,
		wildcard?: boolean,
		version?: [number, number, number],
	): Promise<Record<string, unknown>> {
		throw new Error("Method not implemented.");
	}

	copilot_chat(
		scope: CopilotScope,
		board: IBoard | null,
		catalogNodes: INode[] | undefined,
		selectedNodeIds: string[],
		currentSurface: SurfaceComponent[] | null,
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
		nested?: boolean,
		readOnly?: boolean,
		toolContext?: import("../../../lib/schema/copilot").CopilotToolContext,
		_requestId?: string,
		_rawUserPrompt?: string,
		appId?: string,
	): Promise<UnifiedCopilotResponse> {
		throw new Error("Method not implemented.");
	}
}
