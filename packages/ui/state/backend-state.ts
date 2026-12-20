"use client";

import { createContext, useContext } from "react";
import { create } from "zustand";

import type { MeetingClient } from "../lib/meetings/types";
import type { IProfile } from "../types";
import type { IAIState } from "./backend-state/ai-state";
import type { IAnalyticsState } from "./backend-state/analytics-state";
import type { IApiKeyState } from "./backend-state/api-key-state";
import type { IApiState } from "./backend-state/api-state";
import type {
	AppCommentItem,
	AppCommentsResponse,
	IAppState,
	IPurchaseResponse,
	UpsertAppCommentRequest,
	UpsertAppCommentResponse,
} from "./backend-state/app-state";
import type { IAudioState } from "./backend-state/audio-state";
import type { IBitState } from "./backend-state/bit-state";
import type {
	IApplyFlowIrCommitResponse,
	IApplyFlowScriptResponse,
	IBoardMutationOptions,
	IBoardServerResetResult,
	IBoardState,
	IBoardSyncQueueEntry,
	IBoardSyncStatus,
	ICheckFlowScriptReconcileResponse,
	IFlowScriptDiagnostic,
	IScopedFlowScriptResponse,
} from "./backend-state/board-state";
import type { IBotDiscordState } from "./backend-state/bot-channels-state";
import type { IBotState } from "./backend-state/bot-state";
import type { IBotTeamState } from "./backend-state/bot-team-state";
import type { IDataSourceState } from "./backend-state/data-source-state";
import type { IDatabaseState } from "./backend-state/db-state";
import {
	EmptyAIState,
	EmptyApiKeyState,
	EmptyApiState,
	EmptyAppState,
	EmptyBitState,
	EmptyBoardState,
	EmptyDataSourceState,
	EmptyDatabaseState,
	EmptyEventState,
	EmptyGraphState,
	EmptyHelperState,
	EmptyLockedStorageState,
	EmptyQueryState,
	EmptyRoleState,
	EmptyRouteState,
	EmptyStorageState,
	EmptyTeamState,
	EmptyTemplateState,
	EmptyUserState,
} from "./backend-state/empty-states";
import { EmptyUsageState } from "./backend-state/empty-states";
import type { IEventState } from "./backend-state/event-state";
import type { IGraphState } from "./backend-state/graph-state";
import type {
	IHelperState,
	ITemporaryFlowPath,
	ITemporaryUploadExecutionTarget,
	ITemporaryUploadedFile,
} from "./backend-state/helper-state";
import type { IInboxState } from "./backend-state/inbox-state";
import type { ILockedStorageState } from "./backend-state/locked-storage-state";
import type { IOfflineWritesState } from "./backend-state/offline-writes-state";
import type { IPageState } from "./backend-state/page-state";
import type { IQueryState } from "./backend-state/query-state";
import type { IRegistryState } from "./backend-state/registry-state";
import type { IRoleState } from "./backend-state/role-state";
import type { IAppRouteState } from "./backend-state/route-state";
import type { ISalesState } from "./backend-state/sales-state";
import type {
	IEventRegistration,
	ISinkState,
	LocalTriggerState,
} from "./backend-state/sink-state";
import type { IStorageState } from "./backend-state/storage-state";

export type {
	IStorageListOptions,
	IStorageUploadOptions,
} from "./backend-state/storage-state";
import type { ITeamState } from "./backend-state/team-state";
import type { ITemplateState } from "./backend-state/template-state";
import type {
	IUsageRequestOptions,
	IUsageState,
} from "./backend-state/usage-state";
import type { IUserState } from "./backend-state/user-state";
import type { IWidgetState } from "./backend-state/widget-state";

export * from "./backend-state/api-key-state";
export * from "./backend-state/api-key-state";
export * from "./backend-state/api-state";
export * from "./backend-state/audio-state";
export * from "./backend-state/bot-state";
export * from "./backend-state/bot-team-state";
export * from "./backend-state/empty-states/index";
export * from "./backend-state/inbox-state";
export * from "./backend-state/registry-state";
export * from "./backend-state/idb-route-state";
export * from "./backend-state/locked-storage-state";
export * from "./backend-state/offline-writes-state";
export * from "./backend-state/sales-state";
export type {
	IAIState,
	IApiKeyState,
	IApiState,
	AppCommentItem,
	AppCommentsResponse,
	IAppState,
	IPurchaseResponse,
	UpsertAppCommentRequest,
	UpsertAppCommentResponse,
	IAppRouteState,
	IBitState,
	IBoardState,
	IBoardMutationOptions,
	IBoardServerResetResult,
	IBoardSyncQueueEntry,
	IBoardSyncStatus,
	IApplyFlowIrCommitResponse,
	IApplyFlowScriptResponse,
	ICheckFlowScriptReconcileResponse,
	IFlowScriptDiagnostic,
	IScopedFlowScriptResponse,
	IEventState,
	IHelperState,
	IPageState,
	IRegistryState,
	IRoleState,
	ISinkState,
	IEventRegistration,
	LocalTriggerState,
	IStorageState,
	ITeamState,
	ITemplateState,
	IUserState,
	IWidgetState,
	IUsageRequestOptions,
	IUsageState,
	IAnalyticsState,
	IGraphState,
	ITemporaryFlowPath,
	ITemporaryUploadExecutionTarget,
	ITemporaryUploadedFile,
};

export type { SinkType } from "./backend-state/sink-state";

export type {
	IInboundEmailAddress,
	IEventRunsResult,
	IEventTimeline,
	IEventTimelineEntry,
	IEventTimelineRun,
	IEventUpsertOptions,
} from "./backend-state/event-state";

export type {
	IGetPageOptions,
	IPageBootstrap,
	IPage,
	IWidgetRef,
	PageContent,
	PageLayoutType,
	PageMeta,
	PageListItem,
	CanvasSettings,
	WidgetInstance,
} from "./backend-state/page-state";

export type { IRouteMapping } from "./backend-state/route-state";

export type {
	CustomizationOption,
	CustomizationType,
	IWidget,
	ValidationRule,
	Version,
	VersionType,
} from "./backend-state/widget-state";

export { applyWidgetRename } from "./backend-state/widget-state";

export type { IMediaItem } from "./backend-state/app-state";

export type {
	IAccessibleApp,
	IAppConnection,
	IAppConnectionStatus,
	IAppConnectionsResponse,
	IAppContentStats,
	IChangeGroupVisibilityResult,
	ICreateGroupPayload,
	IGroup,
	IGroupMember,
	IGroupMembershipRequest,
	IGroupPublicationLog,
	IGroupPublicationRequest,
	IGroupPublicationStatus,
	IMemberReadiness,
	IOwnRole,
	IUpdateGroupPayload,
	IBackendRole,
	IInvite,
	IInviteLink,
	IJoinRequest,
	IMember,
	IProcessCase,
	IProcessCaseDetailResponse,
	IProcessCaseRun,
	IProcessCasesResponse,
	IProcessFlow,
	IProcessGraphEdge,
	IProcessGraphNode,
	IProcessGraphResponse,
	IProcessNote,
	IRemoteEvent,
	IRemoteEventDetail,
	IRemoteMcpResource,
	IRemoteMcpTool,
	IRemoteRestFile,
	IRemoteRestRoute,
	IStorageItemActionResult,
	INotification,
	INotificationsOverview,
	INotificationEvent,
	NotificationType,
	IRuntimeVariable,
	IOAuthRequirement,
	IPrerunBoardResponse,
	IPrerunEventResponse,
	IUserLookup,
} from "./backend-state/types";
export * from "./backend-state/data-source-state";
export * from "./backend-state/db-state";
export * from "./backend-state/graph-state";
export * from "./backend-state/query-state";
export type {
	IPushTargetStatus,
	IRegisterPushTargetRequest,
	IRegisterPushTargetResponse,
	IUserWidgetInfo,
	IUserTemplateInfo,
} from "./backend-state/user-state";

export interface ICapabilities {
	needsSignIn: boolean;
	canHostLlamaCPP: boolean;
	canHostMLX: boolean;
	canHostEmbeddings: boolean;
	canExecuteLocally: boolean;
	/** Desktop runtimes may reuse installed agent CLI credentials. */
	canUseNativeAgentProviders?: boolean;
	/** Runs here reach models hosted on the user's devices (the desktop connector); never the web. */
	deviceModels?: boolean;
}

export interface IBackendState {
	/** Capture host presentation state before a native FlowPilot run starts. */
	prepareFlowpilotRun?: () => Promise<void>;
	appState: IAppState;
	apiState: IApiState;
	apiKeyState: IApiKeyState;
	bitState: IBitState;
	boardState: IBoardState;
	userState: IUserState;
	teamState: ITeamState;
	roleState: IRoleState;
	storageState: IStorageState;
	/** Write-once versioned files; disabled for offline apps and hosts without a locked bucket. */
	lockedStorageState: ILockedStorageState;
	templateState: ITemplateState;
	helperState: IHelperState;
	eventState: IEventState;
	aiState: IAIState;
	dbState: IDatabaseState;
	graphState: IGraphState;
	queryState: IQueryState;
	/** External databases an app's queries read; online apps only. */
	dataSourceState: IDataSourceState;
	widgetState: IWidgetState;
	pageState: IPageState;
	routeState: IAppRouteState;
	registryState: IRegistryState;
	/** Sink state for managing active event sinks (desktop only) */
	sinkState?: ISinkState;
	/** Sales state for managing app sales and discounts (online apps only) */
	salesState?: ISalesState;
	/** Usage tracking state for LLM, embedding, and execution usage history */
	usageState?: IUsageState;
	/** Analytics state for creator dashboard metrics and feedback */
	analyticsState?: IAnalyticsState;
	/** Speech-to-text: local bits on desktop, the hosted relay otherwise. */
	audioState?: IAudioState;
	/** Offline write buffering for online projects (desktop only) */
	offlineWritesState?: IOfflineWritesState;
	/** The signed-in account's bots; absent without a hub account */
	botState?: IBotState;
	/** Discord relay of the bots on this device; desktop only */
	botDiscordState?: IBotDiscordState;
	/** Teams of bots and people on the account's hub; absent without a hub account */
	botTeamState?: IBotTeamState;
	/** Conversations between people and bots; absent without a hub account */
	inboxState?: IInboxState;
	/** Scheduled meetings with temporary participant access, separate from room membership. */
	meetingClient?: MeetingClient;

	/** Optional runtime profile (desktop/mobile providers populate this). */
	profile?: IProfile;

	capabilities(): ICapabilities;
	isOffline(appId: string): Promise<boolean>;
	/**
	 * True only when this device positively knows the app is local-only.
	 * `isOffline` also answers true for an app whose visibility has never been
	 * cached, so it cannot be used to rule out the server.
	 */
	isLocalOnly?(appId: string): Promise<boolean>;
}

interface BackendStoreState {
	backend: IBackendState | null;
	setBackend: (backend: IBackendState) => void;
}

export const useBackendStore = create<BackendStoreState>((set) => ({
	backend: null,
	setBackend: (backend: IBackendState) => set({ backend }),
}));

/** Embedded runtimes supply a backend without changing the surrounding Studio session. */
export const BackendContext = createContext<IBackendState | undefined>(
	undefined,
);

interface AuthStatusState {
	/** `undefined` until a host provider pushes its OIDC state. */
	signedIn?: boolean;
	/**
	 * The host still restores a stored session, so a `signedIn: false` may turn true without anyone
	 * signing in. Only hosts that report it set it.
	 */
	restoring?: boolean;
	setSignedIn: (signedIn: boolean) => void;
}

/**
 * Sign-in signal for components in this package, pushed by the host provider
 * (`pushAuthContext`) on every OIDC change. `packages/ui` has no auth context
 * of its own, so without it queries that only a signed-in session can serve
 * fire on every mount while signed out and fail (with retries).
 */
export const useAuthStatusStore = create<AuthStatusState>((set) => ({
	signedIn: undefined,
	setSignedIn: (signedIn: boolean) =>
		set((state) => (state.signedIn === signedIn ? state : { signedIn })),
}));

/** False only while a host positively reports a signed-out session. */
export function useSignedIn(): boolean {
	return useAuthStatusStore((state) => state.signedIn !== false);
}

/** True while the host restores a stored session; whose account this is isn't known yet. */
export function useSignInRestoring(): boolean {
	return useAuthStatusStore((state) => state.restoring === true);
}

const serverBackend: IBackendState = {
	appState: new EmptyAppState(),
	apiState: new EmptyApiState(),
	apiKeyState: new EmptyApiKeyState(),
	bitState: new EmptyBitState(),
	boardState: new EmptyBoardState(),
	userState: new EmptyUserState(),
	teamState: new EmptyTeamState(),
	roleState: new EmptyRoleState(),
	storageState: new EmptyStorageState(),
	lockedStorageState: new EmptyLockedStorageState(),
	templateState: new EmptyTemplateState(),
	helperState: new EmptyHelperState(),
	eventState: new EmptyEventState(),
	aiState: new EmptyAIState(),
	dbState: new EmptyDatabaseState(),
	graphState: new EmptyGraphState(),
	queryState: new EmptyQueryState(),
	dataSourceState: new EmptyDataSourceState(),
	widgetState: new Proxy(
		{},
		{
			get: () => {
				throw new Error("WidgetState is not available during prerender");
			},
		},
	) as IWidgetState,
	pageState: new Proxy(
		{},
		{
			get: () => {
				throw new Error("PageState is not available during prerender");
			},
		},
	) as IPageState,
	routeState: new EmptyRouteState(),
	registryState: new Proxy(
		{},
		{
			get: () => {
				throw new Error("RegistryState is not available during prerender");
			},
		},
	) as IRegistryState,
	usageState: new EmptyUsageState(),
	capabilities: () => ({
		needsSignIn: false,
		canHostLlamaCPP: false,
		canHostMLX: false,
		canHostEmbeddings: false,
		canExecuteLocally: false,
	}),
	isOffline: async () => true,
};

export function useBackend(): IBackendState {
	const scoped = useContext(BackendContext);
	const backend = useBackendStore((state) => state.backend);
	if (scoped) return scoped;
	if (!backend) {
		return serverBackend;
	}
	return backend;
}

/**
 * False while `useBackend()` still hands out the prerender placeholder, whose
 * states throw on every call. Queries that mount before the host provider has
 * published its backend gate on this.
 */
export function useBackendReady(): boolean {
	const scoped = useContext(BackendContext);
	const ready = useBackendStore((state) => state.backend !== null);
	return !!scoped || ready;
}
