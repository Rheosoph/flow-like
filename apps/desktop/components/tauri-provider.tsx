"use client";
import type { IBotDiscordState } from "@flow-like/flow-like-ui/state/backend-state/bot-channels-state";
import { i18n as i18next, useTranslation } from "@flow-like/locales";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { fetch as tauriFetch } from "@tauri-apps/plugin-http";

import {
	type IApiKeyState,
	type IApiState,
	type IAppRouteState,
	type IAppState,
	IAppVisibility,
	type IAudioState,
	type IBackendState,
	type IBit,
	type IBitState,
	type IBoardState,
	type IBotState,
	type IBotTeamState,
	type ICapabilities,
	type IDataSourceState,
	type IDatabaseState,
	type IEventState,
	type IGenericCommand,
	type IGraphState,
	type IHelperState,
	type IInboxState,
	type ILockedStorageState,
	type IPageState,
	type IProfile,
	type IQueryState,
	type IRegistryState,
	type IRoleState,
	type ISalesState,
	type ISinkState,
	type IStorageState,
	type ITeamState,
	type ITemplateState,
	type IUsageState,
	type IUserState,
	type IWidgetState,
	LoadingScreen,
	type QueryClient,
	isAzureBlobStorageUrl,
	offlineSyncDB,
	parseDateValue,
	useAuthStatusStore,
	useBackend,
	useBackendStore,
	useDownloadManager,
	useInvoke,
	useQueryClient,
} from "@flow-like/flow-like-ui";
import type {
	ICommandSync,
	ICommandSyncArchive,
} from "@flow-like/flow-like-ui/lib";
import { getApiOrigin } from "@flow-like/flow-like-ui/lib/api-url";
import { requiresInteractiveSignIn } from "@flow-like/flow-like-ui/lib/auth/oidc-renewal";
import { withEndToEnd } from "@flow-like/flow-like-ui/lib/inbox-e2e";
import type { MeetingClient } from "@flow-like/flow-like-ui/lib/meetings/types";
import { completeMediaUpload } from "@flow-like/flow-like-ui/lib/profile-media-upload";
import { asArray, isRecord } from "@flow-like/flow-like-ui/lib/response-shape";
import type { IAIState } from "@flow-like/flow-like-ui/state/backend-state/ai-state";
import type { IAnalyticsState } from "@flow-like/flow-like-ui/state/backend-state/analytics-state";
import type { IOfflineWritesState } from "@flow-like/flow-like-ui/state/backend-state/offline-writes-state";
import { createId } from "@paralleldrive/cuid2";
import Dexie, { type EntityTable } from "dexie";
import { useCallback, useEffect, useRef, useTransition } from "react";
import type { AuthContextProps } from "react-oidc-context";
import { type IShortcut, appsDB } from "../lib/apps-db";
import { installNativeDeviceAdapter } from "../lib/device-adapter";
import { ExecutionAuthBridge } from "../lib/execution-auth";
import {
	authForHub,
	bindHubAuth,
	hubAuthHeaders,
	hubAuthUser,
	renewHubAuth,
	setHubAuthActive,
	withHubAuth,
} from "../lib/hub-auth";
import { scheduleIDBCleanup } from "../lib/idb-maintenance";
import { tauriInboxCrypto } from "../lib/inbox-e2e";
import { accountSession } from "../lib/local-bots/account";
import { isIOSDevice, isMobileDevice } from "../lib/platform";
import {
	type OnlineProfile,
	PROFILE_BIT_CHECK_INTERVAL_MS,
	createIntervalGate,
	createProfileSyncQueue,
	mergeRemoteProfileMetadata,
	storedSignedImageIsCurrent,
	toLocalProfile,
} from "../lib/profile-sync";
import {
	DEFAULT_CONNECT_TIMEOUT_MS,
	requestTimeoutMs,
	withRequestDeadline,
} from "../lib/request-deadline";
import {
	installNativeHomeAdapter,
	syncNativeHomeSnapshot,
} from "./native-home-adapter";
import {
	installNativeWidgetAdapter,
	syncNativeWidgetSnapshot,
} from "./native-widget-adapter";
import { AiState } from "./tauri-provider/ai-state";
import { AnalyticsState } from "./tauri-provider/analytics-state";
import { ApiKeyState } from "./tauri-provider/api-key-state";
import { TauriApiState, readApiJson } from "./tauri-provider/api-state";
import { AppState } from "./tauri-provider/app-state";
import { AudioState } from "./tauri-provider/audio-state";
import { BitState } from "./tauri-provider/bit-state";
import { BoardState } from "./tauri-provider/board-state";
import { BotDiscordState } from "./tauri-provider/bot-discord-state";
import { BotState } from "./tauri-provider/bot-state";
import { BotTeamState } from "./tauri-provider/bot-team-state";
import type { CommandSyncRemoteIdentity } from "./tauri-provider/command-sync";
import { DataSourceState } from "./tauri-provider/data-source-state";
import { DatabaseState } from "./tauri-provider/db-state";
import { EventState } from "./tauri-provider/event-state";
import { GraphState } from "./tauri-provider/graph-state";
import { HelperState } from "./tauri-provider/helper-state";
import { InboxState } from "./tauri-provider/inbox-state";
import { LockedStorageState } from "./tauri-provider/locked-storage-state";
import { createNativeMeetingClient } from "./tauri-provider/meeting-client";
import { OfflineWritesState } from "./tauri-provider/offline-writes-state";
import { PageState } from "./tauri-provider/page-state";
import { QueryState } from "./tauri-provider/query-state";
import { RegistryState } from "./tauri-provider/registry-state";
import { RoleState } from "./tauri-provider/role-state";
import { RouteState } from "./tauri-provider/route-state";
import { SalesState } from "./tauri-provider/sales-state";
import { SinkState } from "./tauri-provider/sink-state";
import { StorageState } from "./tauri-provider/storage-state";
import { TeamState } from "./tauri-provider/team-state";
import { TemplateState } from "./tauri-provider/template-state";
import { UsageState } from "./tauri-provider/usage-state";
import { UserState } from "./tauri-provider/user-state";
import { subscribeWidgetQueryRefresh } from "./tauri-provider/widget-query-refresh";
import { WidgetState } from "./tauri-provider/widget-state";

interface IBoardLineage {
	key: string;
	appId: string;
	boardId: string;
	/** Nanoseconds since epoch of the last remote updated_at applied or pushed past. */
	updatedAtNs: number;
	recordedAt: Date;
}

// Client-side sync lineage alongside the offline command queue: remembers the
// last remote board revision this client applied or successfully pushed past,
// so a stale remote snapshot (clock skew, equal timestamps, lagging replica)
// is refused instead of clobbering local state.
const boardLineageDB = new Dexie("BoardSyncLineage") as Dexie & {
	lineage: EntityTable<IBoardLineage, "key">;
};

boardLineageDB.version(1).stores({
	lineage: "key, [appId+boardId]",
});

const boardLineageKey = (appId: string, boardId: string): string =>
	`${appId}:${boardId}`;

// One-time resume guards for the whole app session
declare global {
	// eslint-disable-next-line no-var
	var __FL_DL_RESUME_PROMISE__: Promise<void> | undefined;
	// eslint-disable-next-line no-var
	var __FL_DL_RESUMED__: boolean | undefined;
}

const PACKAGE_SESSION_BOOTSTRAP_TIMEOUT_MS = 30_000;
/** How long bot and inbox calls wait for sign-in to restore before they answer from this device. */
const SESSION_SETTLE_TIMEOUT_MS = 10_000;

export class TauriBackend implements IBackendState {
	prepareFlowpilotRun = async () => {
		await Promise.all([syncNativeHomeSnapshot(), syncNativeWidgetSnapshot()]);
	};
	appState: IAppState;
	apiState: IApiState;
	apiKeyState: IApiKeyState;
	bitState: IBitState;
	boardState: IBoardState;
	eventState: IEventState;
	helperState: IHelperState;
	roleState: IRoleState;
	routeState: IAppRouteState;
	storageState: IStorageState;
	lockedStorageState: ILockedStorageState;
	teamState: ITeamState;
	templateState: ITemplateState;
	userState: IUserState;
	aiState: IAIState;
	dbState: IDatabaseState;
	graphState: IGraphState;
	queryState: IQueryState;
	dataSourceState: IDataSourceState;
	widgetState: IWidgetState;
	pageState: IPageState;
	registryState: IRegistryState;
	sinkState: ISinkState;
	salesState: ISalesState;
	botState: IBotState;
	botTeamState: IBotTeamState;
	botDiscordState: IBotDiscordState;
	inboxState: IInboxState;
	meetingClient: MeetingClient;
	usageState: IUsageState;
	audioState: IAudioState;
	analyticsState: IAnalyticsState;
	offlineWritesState: IOfflineWritesState;

	private _apiState: TauriApiState;
	private storedAuth?: AuthContextProps;
	private executionAuthHub?: string;
	private registryAuthUpdate: Promise<void> = Promise.resolve();
	private packageProfileError: Error | null = null;
	private readonly packageSessionWaiters = new Set<{
		resolve: () => void;
		reject: (error: Error) => void;
	}>();
	private readonly sessionWaiters = new Set<() => void>();
	private sessionWaitTimer?: ReturnType<typeof setTimeout>;
	private sessionWaitExpired = false;
	private readonly executionAuth = new ExecutionAuthBridge(
		() => invoke<string>("execution_open_auth_session"),
		(update) => invoke<void>("execution_set_auth", { ...update }),
	);

	constructor(
		public readonly backgroundTaskHandler: (task: Promise<unknown>) => void,
		public queryClient?: QueryClient,
		auth?: AuthContextProps,
		public profile?: IProfile,
		private readonly canHostMLX = false,
		private readonly deviceModels = false,
	) {
		this._apiState = new TauriApiState();
		this.auth = auth;
		this.apiState = this._apiState;
		this.apiKeyState = new ApiKeyState(this);
		this.appState = new AppState(this);
		this.bitState = new BitState(this);
		this.boardState = new BoardState(this);
		this.eventState = new EventState(this);
		this.helperState = new HelperState(this);
		this.roleState = new RoleState(this);
		this.routeState = new RouteState(this);
		this.storageState = new StorageState(this);
		this.lockedStorageState = new LockedStorageState(this);
		this.teamState = new TeamState(this);
		this.templateState = new TemplateState(this);
		this.userState = new UserState(this);
		this.aiState = new AiState(this);
		this.dbState = new DatabaseState(this);
		this.graphState = new GraphState(this);
		this.queryState = new QueryState(this);
		this.dataSourceState = new DataSourceState(this);
		this.widgetState = new WidgetState(this);
		this.pageState = new PageState(this);
		this.registryState = new RegistryState(this);
		this.sinkState = new SinkState();
		this.salesState = new SalesState(this);
		this.botState = new BotState(this);
		this.botTeamState = new BotTeamState(this);
		this.botDiscordState = new BotDiscordState(this);
		this.inboxState = withEndToEnd(
			new InboxState(this),
			tauriInboxCrypto,
			() => accountSession(this)?.sub,
		);
		this.meetingClient = createNativeMeetingClient(this);
		this.usageState = new UsageState(this);
		this.audioState = new AudioState(this);
		this.analyticsState = new AnalyticsState(this);
		this.offlineWritesState = new OfflineWritesState(this);
		this.syncSignInStatus();
	}

	get auth(): AuthContextProps | undefined {
		if (
			(this.executionAuthHub ?? getApiOrigin()) !==
				getApiOrigin(this.profile) ||
			!this.storedAuth ||
			!authForHub(this.profile, this.storedAuth)
		)
			return undefined;
		const user = hubAuthUser(this.storedAuth);
		return user === this.storedAuth.user
			? this.storedAuth
			: {
					...this.storedAuth,
					user,
					isAuthenticated: Boolean(user && !user.expired),
				};
	}

	set auth(auth: AuthContextProps | undefined) {
		this.storedAuth = auth;
		this.executionAuthHub = this.profile && getApiOrigin(this.profile);
		if (auth && this.executionAuthHub)
			setHubAuthActive(auth, bindHubAuth(auth, this.executionAuthHub));
	}

	capabilities(): ICapabilities {
		const isIos = isIOSDevice();

		return {
			needsSignIn: isIos,
			canHostLlamaCPP: !isIos,
			canHostMLX: this.canHostMLX,
			canHostEmbeddings: true,
			canExecuteLocally: true,
			canUseNativeAgentProviders: !isMobileDevice(),
			deviceModels: this.deviceModels,
		};
	}

	pushProfile(profile: IProfile) {
		this.profile = profile;
		// Auth that arrived before any profile belongs to this profile's hub.
		if (!this.executionAuthHub) this.auth = this.storedAuth;
		else if (this.storedAuth && this.executionAuthHub !== getApiOrigin(profile))
			setHubAuthActive(this.storedAuth, false);
		this.syncHubAuthConsumers();
		this.packageProfileError = null;
		this.resolvePackageSessionWaiters();
		this.syncExecutionAuth().catch(() =>
			console.warn("[ExecutionAuth] Failed to update native session"),
		);
		this.refreshRemoteCatalogQueries();
	}

	pushAuthContext(
		auth: AuthContextProps,
		hub = this.profile && getApiOrigin(this.profile),
	) {
		this.storedAuth = auth;
		this.executionAuthHub = hub;
		if (hub) {
			const bound = bindHubAuth(auth, hub);
			setHubAuthActive(auth, bound && hub === getApiOrigin(this.profile));
		}
		this.resolvePackageSessionWaiters();
		this.syncExecutionAuth().catch(() =>
			console.warn("[ExecutionAuth] Failed to update native session"),
		);
		this.syncHubAuthConsumers();
		this.refreshRemoteCatalogQueries();
	}

	private syncSignInStatus() {
		const auth = this.auth;
		const restoring = this.sessionRestoring();
		if (restoring) this.armSessionWait();
		useAuthStatusStore.setState({
			signedIn: Boolean(auth?.isAuthenticated && auth.user?.access_token),
			restoring,
		});
	}

	private syncHubAuthConsumers() {
		const auth = this.auth;
		this._apiState.setAuth(auth ?? null);
		this.syncSignInStatus();
		const token = auth?.user?.access_token ?? null;
		this.registryAuthUpdate = this.registryAuthUpdate
			.then(() => this.registryState.setAuthToken?.(token))
			.catch((e) =>
				console.warn("[RegistryAuth] Failed to set auth token:", e),
			);
	}

	/** Missing project bundles wait for bootstrap; installed widgets can be described immediately. */
	waitForPackageSession(): Promise<void> {
		if (this.packageSessionReady()) return Promise.resolve();
		if (this.packageProfileError) {
			return Promise.reject(this.packageProfileError);
		}
		return new Promise((resolve, reject) => {
			const waiter = {
				resolve: () => {
					clearTimeout(timer);
					this.packageSessionWaiters.delete(waiter);
					resolve();
				},
				reject: (error: Error) => {
					clearTimeout(timer);
					this.packageSessionWaiters.delete(waiter);
					reject(error);
				},
			};
			const timer = setTimeout(
				() =>
					waiter.reject(
						new Error(
							"Sign-in or profile initialization did not finish within 30 seconds.",
						),
					),
				PACKAGE_SESSION_BOOTSTRAP_TIMEOUT_MS,
			);
			this.packageSessionWaiters.add(waiter);
		});
	}

	/**
	 * Resolves once sign-in has restored a session or found none, so bot and inbox calls don't
	 * answer from this device while the account's session is still loading. When it never settles
	 * (a hub without sign-in, offline without a cached config) calls stop waiting after
	 * SESSION_SETTLE_TIMEOUT_MS, until a session settles and a later reload waits again.
	 */
	sessionSettled(): Promise<void> {
		if (!this.sessionRestoring()) return Promise.resolve();
		this.armSessionWait();
		return new Promise((resolve) => this.sessionWaiters.add(resolve));
	}

	pushProfileError(error: Error): void {
		this.packageProfileError = error;
		this.resolvePackageSessionWaiters();
		this.syncSignInStatus();
	}

	sessionRestoring(): boolean {
		return !(
			this.sessionWaitExpired ||
			this.packageSessionReady() ||
			this.packageProfileError
		);
	}

	private armSessionWait(): void {
		this.sessionWaitTimer ??= setTimeout(() => {
			this.sessionWaitExpired = true;
			this.releaseSessionWaiters();
			this.syncSignInStatus();
		}, SESSION_SETTLE_TIMEOUT_MS);
	}

	private packageSessionReady(): boolean {
		return Boolean(
			this.auth &&
				!this.auth.isLoading &&
				(!this.auth.isAuthenticated || this.profile),
		);
	}

	private releaseSessionWaiters(): void {
		clearTimeout(this.sessionWaitTimer);
		this.sessionWaitTimer = undefined;
		for (const resolve of this.sessionWaiters) resolve();
		this.sessionWaiters.clear();
	}

	private resolvePackageSessionWaiters(): void {
		const ready = this.packageSessionReady();
		if (ready) this.sessionWaitExpired = false;
		if (!ready && !this.packageProfileError) return;
		this.releaseSessionWaiters();
		for (const waiter of this.packageSessionWaiters) {
			if (ready) waiter.resolve();
			else if (this.packageProfileError)
				waiter.reject(this.packageProfileError);
		}
		this.packageSessionWaiters.clear();
	}

	/**
	 * The user signed in to this hub, kept while its token is expired: offline
	 * the native side falls back to the role the hub last confirmed for them,
	 * and a reachable hub rejects the expired token itself.
	 */
	private executionUser() {
		return this.executionAuthHub === getApiOrigin(this.profile)
			? this.auth?.user
			: undefined;
	}

	private syncExecutionAuth(): Promise<void> {
		const user = this.executionUser();
		const token = user?.access_token;
		const subject = user?.profile.sub;
		return this.executionAuth.update({
			hub: getApiOrigin(this.profile),
			token: token && subject ? token : null,
			subject: token && subject ? subject : null,
		});
	}

	async prepareExecutionAuth(): Promise<string> {
		const hub = getApiOrigin(this.profile);
		const auth = this.auth;
		const user = this.executionUser();
		if (
			auth &&
			user &&
			(typeof navigator === "undefined" || navigator.onLine) &&
			(user.expired ||
				(user.expires_at !== undefined &&
					user.expires_at <= Date.now() / 1000 + 30))
		) {
			try {
				await renewHubAuth(auth);
				this.syncHubAuthConsumers();
			} catch (error) {
				// Native offline execution can still use the last confirmed identity during an outage.
				if (requiresInteractiveSignIn(error)) throw error;
			}
		}
		if (
			hub !== getApiOrigin(this.profile) ||
			user?.profile.sub !== this.executionUser()?.profile.sub
		)
			throw new Error("The Hub account changed before execution started.");
		await this.syncExecutionAuth();
		await this.executionAuth.ready();
		if (!this.executionUser()?.access_token) {
			throw new Error(
				"Sign in to this hub before running an online project locally.",
			);
		}
		return getApiOrigin(this.profile);
	}

	get executionSessionId(): string {
		return this.executionAuth.sessionId;
	}

	pushQueryClient(queryClient: QueryClient) {
		this.queryClient = queryClient;
		this.refreshRemoteCatalogQueries();
	}

	async refreshWidgetQueries() {
		if (
			!this.queryClient ||
			!this.profile ||
			!this.auth ||
			this.auth.isLoading
		) {
			return;
		}

		const queryClient = this.queryClient;
		await Promise.all(
			[
				[this.widgetState.getWidgets.name || "backendFn"],
				[this.widgetState.getWidget.name || "backendFn"],
				["app-package-widgets"],
			].map(async (queryKey) => {
				// Invalidation alone reuses an unfinished first read, which may have
				// already chosen local storage before the session became available.
				await queryClient.cancelQueries({ queryKey });
				await queryClient.invalidateQueries({
					queryKey,
					refetchType: "active",
				});
			}),
		);
	}

	private refreshRemoteCatalogQueries() {
		if (
			!this.queryClient ||
			!this.profile ||
			!this.auth ||
			this.auth.isLoading
		) {
			return;
		}

		// /use can mount while native auth/profile bootstrap is still in progress.
		// Local routes, events, and widgets can otherwise remain cached after the
		// backend becomes capable of remote synchronization.
		const queryClient = this.queryClient;
		void Promise.all([
			queryClient.invalidateQueries({
				queryKey: [this.routeState.getRoutes.name || "backendFn"],
				refetchType: "active",
			}),
			queryClient.invalidateQueries({
				queryKey: [this.eventState.getEvents.name || "backendFn"],
				refetchType: "active",
			}),
			this.refreshWidgetQueries(),
		]).catch((error) => {
			console.warn(
				"[CatalogSync] Failed to refresh routes/events/widgets after auth bootstrap:",
				error,
			);
		});
	}

	async isOffline(appId: string): Promise<boolean> {
		const visibility = await this.appVisibility(appId);
		return visibility === undefined || visibility === IAppVisibility.Offline;
	}

	/** True only when local metadata explicitly identifies an app as local-only. */
	async isLocalOnly(appId: string): Promise<boolean> {
		return (await this.appVisibility(appId)) === IAppVisibility.Offline;
	}

	/**
	 * Whether an app's stored files are on this device. An app with no local
	 * manifest (a hosted bot's workspace) keeps them on the hub; signing them
	 * here hands out `asset://` links to files that do not exist. Signed out,
	 * the hub is out of reach, so the device is the only place left to look.
	 */
	async storesFilesLocally(appId: string): Promise<boolean> {
		const visibility = await this.appVisibility(appId);
		if (visibility !== undefined) return visibility === IAppVisibility.Offline;
		return !(this.auth?.isAuthenticated && this.profile);
	}

	private async appVisibility(
		appId: string,
	): Promise<IAppVisibility | undefined> {
		const status = await appsDB.visibility.get(appId);
		if (typeof status !== "undefined") {
			return status.visibility;
		}
		try {
			const app = await invoke<{ visibility?: IAppVisibility }>("get_app", {
				appId,
			});
			// Only a visibility the manifest actually states is worth caching.
			// Guessing "offline" here and persisting the guess is not a neutral
			// default: it is sticky, and it makes `isLocalOnly` claim a hosted app
			// is local-only, which closes the one door that downloads its boards
			// (`materializeBoardFromRemote`). An absent value stays unknown so the
			// callers that distinguish the two can still ask the hub.
			if (typeof app.visibility === "undefined") {
				return undefined;
			}
			await appsDB.visibility.put({ visibility: app.visibility, appId });
			return app.visibility;
		} catch {
			return undefined;
		}
	}

	async pushOfflineSyncCommand(
		appId: string,
		boardId: string,
		chunks: IGenericCommand[][],
		idempotencyKey?: string,
		chunkOffset = 0,
		commands?: IGenericCommand[],
		blockedReason?: string,
		remoteIdentity?: CommandSyncRemoteIdentity,
	) {
		console.log("Pushing offline sync command", {
			appId,
			boardId,
			chunkCount: chunks.length,
			commandCount:
				chunks.reduce((count, chunk) => count + chunk.length, 0) +
				(commands?.length ?? 0),
			blocked: Boolean(blockedReason),
		});
		const commandId = idempotencyKey
			? `${appId}${boardId}${idempotencyKey}`
			: createId();
		await offlineSyncDB.transaction("rw", offlineSyncDB.commands, async () => {
			// Preserve an already-queued undelivered tail. A renderer replay of the full receipt
			// must not overwrite it and resend chunks that the server already accepted.
			if (idempotencyKey && (await offlineSyncDB.commands.get(commandId)))
				return;
			const latest = await offlineSyncDB.commands.orderBy("sequence").last();
			const sequence = Math.max(Date.now() * 1000, (latest?.sequence ?? 0) + 1);
			await offlineSyncDB.commands.put({
				commandId,
				appId,
				boardId,
				chunks,
				commands,
				createdAt: new Date(),
				idempotencyKey,
				chunkOffset,
				sequence,
				blockedReason,
				remoteIdentityVersion: 1,
				remoteProfileId: remoteIdentity
					? remoteIdentity.remoteProfileId
					: this.profile?.id,
				remotePrincipalId: remoteIdentity
					? remoteIdentity.remotePrincipalId
					: this.auth?.user?.profile.sub,
				remoteHub: remoteIdentity
					? remoteIdentity.remoteHub
					: this.profile?.hub,
				deferReceiptAckUntilNativeTerminal:
					idempotencyKey?.startsWith("flowpilot-board-edit:") === true,
			});
		});
	}

	async checkpointOfflineSyncCommand(
		commandId: string,
		remainingChunks: IGenericCommand[][],
		chunkOffset: number,
		idempotencyKey: string,
		receiptKey: string,
		deferReceiptAck: boolean,
	): Promise<void> {
		await offlineSyncDB.transaction("rw", offlineSyncDB.commands, async () => {
			const existing = await offlineSyncDB.commands.get(commandId);
			if (!existing) return;
			const deferredReceiptAcks = deferReceiptAck
				? Array.from(
						new Set([...(existing.deferredReceiptAcks ?? []), receiptKey]),
					)
				: existing.deferredReceiptAcks;
			await offlineSyncDB.commands.put({
				...existing,
				commands: undefined,
				chunks: remainingChunks,
				chunkOffset,
				idempotencyKey,
				pendingReceiptAck: deferReceiptAck ? undefined : receiptKey,
				deferredReceiptAcks,
			});
		});
	}

	async migrateLegacyOfflineSyncCommand(
		commandId: string,
		chunks: IGenericCommand[][],
		idempotencyKey: string,
	): Promise<void> {
		await offlineSyncDB.transaction("rw", offlineSyncDB.commands, async () => {
			const existing = await offlineSyncDB.commands.get(commandId);
			if (!existing || existing.chunks) return;
			// Freeze the exact recovery partition and key before its first POST. Recomputing
			// either after a crash could reuse `:0` for a different digest and permanently
			// conflict with the server's durable idempotency receipt.
			await offlineSyncDB.commands.put({
				...existing,
				commands: undefined,
				chunks,
				chunkOffset: existing.chunkOffset ?? 0,
				idempotencyKey,
			});
		});
	}

	async blockOfflineSyncCommand(
		commandId: string,
		blockedReason: string,
	): Promise<void> {
		await offlineSyncDB.transaction("rw", offlineSyncDB.commands, async () => {
			const existing = await offlineSyncDB.commands.get(commandId);
			if (!existing) return;
			await offlineSyncDB.commands.put({
				...existing,
				blockedReason,
			});
		});
	}

	/**
	 * Replace the payload of a queued batch that has never been delivered.
	 *
	 * Only used to restate `on_update`-derived node state a batch failed to capture, so the batch
	 * becomes replayable on the Hub. The row keeps its id, sequence, idempotency key and remote
	 * identity, so ordering and ownership are untouched; the caller must guarantee the server has
	 * not seen this payload, because the durable receipt is keyed on its digest.
	 */
	async repairOfflineSyncCommand(
		commandId: string,
		chunks: IGenericCommand[][],
	): Promise<void> {
		await offlineSyncDB.transaction("rw", offlineSyncDB.commands, async () => {
			const existing = await offlineSyncDB.commands.get(commandId);
			if (!existing) return;
			if ((existing.chunkOffset ?? 0) !== 0 || existing.pendingReceiptAck) {
				return;
			}
			await offlineSyncDB.commands.put({
				...existing,
				chunks,
				commands: undefined,
			});
		});
	}

	/**
	 * Record why a delivery attempt failed. Purely diagnostic: the batch stays queued and ordered,
	 * but the reason survives restarts so a permanently rejected payload is visible instead of
	 * silently blocking every later edit for the same board.
	 */
	async recordOfflineSyncFailure(
		commandId: string,
		failure: { status?: number; message: string },
	): Promise<void> {
		await offlineSyncDB.transaction("rw", offlineSyncDB.commands, async () => {
			const existing = await offlineSyncDB.commands.get(commandId);
			if (!existing) return;
			await offlineSyncDB.commands.put({
				...existing,
				lastFailureStatus: failure.status,
				lastFailureMessage: failure.message.slice(0, 2000),
				lastFailureAt: new Date(),
				failedAttempts: (existing.failedAttempts ?? 0) + 1,
			});
		});
	}

	async bindLegacyOfflineSyncCommand(
		commandId: string,
		remoteIdentity: CommandSyncRemoteIdentity,
	): Promise<void> {
		await offlineSyncDB.transaction("rw", offlineSyncDB.commands, async () => {
			const existing = await offlineSyncDB.commands.get(commandId);
			if (!existing || existing.remoteIdentityVersion === 1) return;
			await offlineSyncDB.commands.put({
				...existing,
				remoteIdentityVersion: 1,
				remoteProfileId: remoteIdentity.remoteProfileId,
				remotePrincipalId: remoteIdentity.remotePrincipalId,
				remoteHub: remoteIdentity.remoteHub,
			});
		});
	}

	async completeOfflineSyncReceiptAck(
		commandId: string,
		pendingReceiptAck: string,
	): Promise<void> {
		await offlineSyncDB.transaction("rw", offlineSyncDB.commands, async () => {
			const existing = await offlineSyncDB.commands.get(commandId);
			if (!existing || existing.pendingReceiptAck !== pendingReceiptAck) return;
			if (
				(existing.chunks?.length ?? 0) === 0 &&
				(existing.deferredReceiptAcks?.length ?? 0) === 0
			) {
				await offlineSyncDB.commands.delete(commandId);
				return;
			}
			await offlineSyncDB.commands.put({
				...existing,
				pendingReceiptAck: undefined,
			});
		});
	}

	async deferOfflineSyncReceiptAck(
		commandId: string,
		receiptKey: string,
	): Promise<void> {
		await offlineSyncDB.transaction("rw", offlineSyncDB.commands, async () => {
			const existing = await offlineSyncDB.commands.get(commandId);
			if (!existing || existing.pendingReceiptAck !== receiptKey) return;
			await offlineSyncDB.commands.put({
				...existing,
				pendingReceiptAck: undefined,
				deferReceiptAckUntilNativeTerminal: true,
				deferredReceiptAcks: Array.from(
					new Set([...(existing.deferredReceiptAcks ?? []), receiptKey]),
				),
			});
		});
	}

	async getOfflineSyncCommands(
		appId: string,
		boardId: string,
	): Promise<ICommandSync[]> {
		const commands = await offlineSyncDB.commands
			.where({
				appId: appId,
				boardId: boardId,
			})
			.toArray();

		return commands.toSorted((a, b) => {
			const aOrder = a.sequence ?? a.createdAt.getTime() * 1000;
			const bOrder = b.sequence ?? b.createdAt.getTime() * 1000;
			return aOrder - bOrder || a.commandId.localeCompare(b.commandId);
		});
	}

	async clearOfflineSyncCommands(
		commandId: string,
		appId: string,
		boardId: string,
	): Promise<void> {
		await offlineSyncDB.commands.delete(commandId);
	}

	/**
	 * Move queued batches out of the outbox as part of an explicit server-authoritative reset.
	 *
	 * Archive and delete share one transaction: a crash between them would either lose the only
	 * copy of an undelivered edit or leave it queued and still wedging the board.
	 */
	async archiveOfflineSyncCommands(
		appId: string,
		boardId: string,
		commandIds: readonly string[],
		archiveReason: string,
	): Promise<number> {
		if (commandIds.length === 0) return 0;
		const archivedAt = new Date();
		let archived = 0;
		await offlineSyncDB.transaction(
			"rw",
			offlineSyncDB.commands,
			offlineSyncDB.discarded,
			async () => {
				for (const commandId of commandIds) {
					const existing = await offlineSyncDB.commands.get(commandId);
					if (
						!existing ||
						existing.appId !== appId ||
						existing.boardId !== boardId
					)
						continue;
					await offlineSyncDB.discarded.put({
						...existing,
						archiveId: `${commandId}${archivedAt.getTime()}`,
						archivedAt,
						archiveReason,
					});
					await offlineSyncDB.commands.delete(commandId);
					archived += 1;
				}
			},
		);
		return archived;
	}

	async listOfflineSyncArchive(
		appId: string,
		boardId: string,
	): Promise<ICommandSyncArchive[]> {
		const entries = await offlineSyncDB.discarded
			.where({ appId: appId, boardId: boardId })
			.toArray();
		return entries.toSorted(
			(a, b) => a.archivedAt.getTime() - b.archivedAt.getTime(),
		);
	}

	async getBoardLineage(
		appId: string,
		boardId: string,
	): Promise<number | undefined> {
		const entry = await boardLineageDB.lineage.get(
			boardLineageKey(appId, boardId),
		);
		return entry?.updatedAtNs;
	}

	/** Max-merge: the lineage timestamp only ever moves forward. */
	async recordBoardLineage(
		appId: string,
		boardId: string,
		updatedAtNs: number,
	): Promise<void> {
		if (!Number.isFinite(updatedAtNs) || updatedAtNs <= 0) return;

		const key = boardLineageKey(appId, boardId);
		await boardLineageDB.transaction("rw", boardLineageDB.lineage, async () => {
			const existing = await boardLineageDB.lineage.get(key);
			if (existing && existing.updatedAtNs >= updatedAtNs) return;
			await boardLineageDB.lineage.put({
				key,
				appId,
				boardId,
				updatedAtNs,
				recordedAt: new Date(),
			});
		});
	}

	/**
	 * Forget the last applied revision for one board.
	 *
	 * `recordBoardLineage` only moves forward, so a lineage stamped from a clock-skewed local
	 * board refuses every real server revision afterwards. A server-authoritative reset must
	 * clear it, or the snapshot it just fetched is rejected by the next background sync.
	 */
	async clearBoardLineage(appId: string, boardId: string): Promise<void> {
		await boardLineageDB.lineage.delete(boardLineageKey(appId, boardId));
	}

	async uploadSignedUrl(
		signedUrl: string,
		file: File,
		completedFiles: number,
		totalFiles: number,
		onProgress?: (progress: number) => void,
	): Promise<void> {
		await new Promise<void>((resolve, reject) => {
			const xhr = new XMLHttpRequest();

			xhr.upload.addEventListener("progress", (event) => {
				if (event.lengthComputable) {
					const fileProgress = event.loaded / event.total;
					const totalProgress =
						((completedFiles + fileProgress) / totalFiles) * 100;
					onProgress?.(totalProgress);
				}
			});

			xhr.addEventListener("load", () => {
				if (xhr.status >= 200 && xhr.status < 300) {
					resolve();
				} else {
					reject(
						new Error(
							i18next.t(
								"uploadFailedWithStatusStatusStatustext",
								"Upload failed with status {{status}}: {{statusText}}",
								{ status: xhr.status, statusText: xhr.statusText },
							),
						),
					);
				}
			});

			xhr.addEventListener("error", () => {
				reject(new Error("Upload failed: Network error (possible CORS issue)"));
			});

			xhr.open("PUT", signedUrl);
			xhr.setRequestHeader(
				"Content-Type",
				file.type || "application/octet-stream",
			);

			// Azure Blob Storage requires x-ms-blob-type header
			if (isAzureBlobStorageUrl(signedUrl)) {
				xhr.setRequestHeader("x-ms-blob-type", "BlockBlob");
			}

			xhr.send(file);
		});

		onProgress?.((completedFiles / totalFiles) * 100);
	}
}

export function TauriProvider({
	children,
}: Readonly<{ children: React.ReactNode }>) {
	const queryClient = useQueryClient();
	const { backend, setBackend } = useBackendStore();
	const { setDownloadBackend, download } = useDownloadManager();
	const [isPending, startTransition] = useTransition();
	useEffect(installNativeDeviceAdapter, []);
	useEffect(installNativeHomeAdapter, []);
	useEffect(installNativeWidgetAdapter, []);

	// Safety to avoid state updates after unmount during resume
	const mountedRef = useRef(true);
	useEffect(() => {
		mountedRef.current = true;
		return () => {
			mountedRef.current = false;
		};
	}, []);

	// Resume downloads exactly once per app lifecycle
	const resumeDownloads = useCallback(async () => {
		if (globalThis.__FL_DL_RESUME_PROMISE__) {
			await globalThis.__FL_DL_RESUME_PROMISE__;
			return;
		}

		globalThis.__FL_DL_RESUME_PROMISE__ = (async () => {
			try {
				// Small defer to let backend wire up
				await new Promise((r) => setTimeout(r, 100));

				// First-time resume: ask backend for items to resume
				if (!globalThis.__FL_DL_RESUMED__) {
					console.time("Resuming Downloads (init_downloads)");
					const downloads = await invoke<{ [key: string]: IBit }>(
						"init_downloads",
					);
					console.timeEnd("Resuming Downloads (init_downloads)");
					const items = Object.keys(downloads).map((bitId) => downloads[bitId]);

					if (items.length) {
						console.time("Resuming download requests");
						// A registry entry that outlived its download would
						// otherwise re-announce a finished artifact as a fresh
						// download on every launch.
						const pending = await Promise.all(
							items.map(async (item) => {
								try {
									const installed = await invoke<boolean>("is_bit_installed", {
										bit: item,
									});
									return installed ? undefined : item;
								} catch {
									return item;
								}
							}),
						);
						await Promise.allSettled(
							pending
								.filter((item): item is IBit => item !== undefined)
								.map((item) => download(item)),
						);
						console.timeEnd("Resuming download requests");
					}
					globalThis.__FL_DL_RESUMED__ = true;
					return;
				}

				// Subsequent mounts: only hydrate UI state, do not re-trigger init
				console.time("Hydrating Downloads (get_downloads)");
				const snapshot = await invoke<{ [key: string]: IBit }>("get_downloads");
				console.timeEnd("Hydrating Downloads (get_downloads)");
				const items = Object.keys(snapshot).map((bitId) => snapshot[bitId]);

				// Calling download(item) is safe because the manager de-duplicates in-flight calls.
				if (items.length) {
					await Promise.allSettled(items.map((item) => download(item)));
				}
			} catch (e) {
				console.error("resumeDownloads failed:", e);
			}
		})();

		await globalThis.__FL_DL_RESUME_PROMISE__;
	}, [download]);

	// Kick off resume when a backend is set
	useEffect(() => {
		if (!backend) return;
		startTransition(() => {
			void resumeDownloads();
		});
	}, [backend, resumeDownloads]);

	// Keep backend references in sync
	useEffect(() => {
		if (backend && backend instanceof TauriBackend && queryClient) {
			backend.pushQueryClient(queryClient);
		}
	}, [backend, queryClient]);

	// The shared query client disables focus/reconnect refetching. Refresh widgets
	// explicitly, even when profile synchronization returns unchanged metadata.
	useEffect(() => {
		if (!(backend instanceof TauriBackend)) return;
		return subscribeWidgetQueryRefresh(() => backend.refreshWidgetQueries());
	}, [backend]);

	// Registry changes can also change dynamic pins on already-open boards.
	// Native refreshes those cached boards before emitting this event; invalidate
	// both query families so the editor picks up the refreshed contracts.
	useEffect(() => {
		const unlisten = listen("catalog-updated", () => {
			queryClient.invalidateQueries({ queryKey: ["getCatalog"] });
			queryClient.invalidateQueries({ queryKey: ["app-catalog-nodes"] });
			queryClient.invalidateQueries({ queryKey: ["getBoard"] });
			queryClient.invalidateQueries({ queryKey: ["local-installed-packages"] });
		});
		return () => {
			unlisten.then((fn) => fn());
		};
	}, [queryClient]);

	// Eagerly initialize the WASM package registry so installed packages
	// appear in the catalog without requiring the user to visit the store.
	useEffect(() => {
		if (!backend) return;
		backend.registryState
			.init?.()
			.then(() => {
				queryClient.invalidateQueries({ queryKey: ["getCatalog"] });
				queryClient.invalidateQueries({ queryKey: ["app-catalog-nodes"] });
				// The event listener may still be attaching during startup.
				queryClient.invalidateQueries({ queryKey: ["getBoard"] });
			})
			.catch((e: unknown) => {
				console.warn("Registry init (eager):", e);
			});
	}, [backend, queryClient]);

	useEffect(() => {
		let cancelled = false;

		const initializeBackend = async () => {
			let canHostMLX = false;
			try {
				canHostMLX = await invoke<boolean>("can_host_mlx");
			} catch (error) {
				console.warn("Failed to detect MLX support:", error);
			}
			let deviceModels = false;
			try {
				deviceModels = await invoke<boolean>("device_models_available");
			} catch (error) {
				console.warn("Failed to detect device model support:", error);
			}

			// Publish the backend only after capability detection. Consumers never
			// observe a stale backend object whose synchronous capabilities changed
			// without a React store update.
			if (cancelled || !mountedRef.current) return;

			console.time("TauriProvider Initialization");
			const backend = new TauriBackend(
				(promise) => {
					promise
						.then((result) => {
							console.log("Background task completed:", result);
						})
						.catch((error) => {
							console.error("Background task failed:", error);
						});
				},
				queryClient,
				undefined,
				undefined,
				canHostMLX,
				deviceModels,
			);
			console.timeEnd("TauriProvider Initialization");

			console.time("Setting Backend");
			setBackend(backend);
			console.timeEnd("Setting Backend");

			console.time("Setting Download Backend");
			setDownloadBackend(backend);
			console.timeEnd("Setting Download Backend");

			scheduleIDBCleanup();
		};

		void initializeBackend();
		return () => {
			cancelled = true;
		};
	}, [queryClient, setBackend, setDownloadBackend]);

	if (!backend) {
		return <LoadingScreen progress={50} />;
	}

	return <>{children}</>;
}

/**
 * The profile sync queue awaits every request in turn, so one left on a
 * half-open socket (network lost mid-request) would stall profile sync for the
 * session. The deadline spans the body read, which is buffered here.
 */
async function fetchProfileResource(
	url: string,
	init: RequestInit,
	session?: { profile: IProfile; auth: AuthContextProps },
): Promise<Response> {
	const bodyBytes =
		typeof init.body === "string"
			? init.body.length
			: init.body instanceof Uint8Array
				? init.body.byteLength
				: 0;
	return withRequestDeadline(
		url.split("?")[0],
		async ({ signal }) => {
			const send = (token?: string) =>
				tauriFetch(url, {
					...init,
					...(session ? { headers: hubAuthHeaders(init.headers, token) } : {}),
					connectTimeout: DEFAULT_CONNECT_TIMEOUT_MS,
					signal,
				});
			const response = session
				? await withHubAuth(session.profile, session.auth, send)
				: await send();
			const body = response.body === null ? null : await response.arrayBuffer();
			const buffered = new Response(body, {
				status: response.status,
				statusText: response.statusText,
				headers: response.headers,
			});
			Object.defineProperty(buffered, "url", { value: response.url });
			return buffered;
		},
		{ timeoutMs: requestTimeoutMs("profile", init.method, bodyBytes) },
	);
}

async function readOnlineProfiles(
	response: Response,
	url: string,
): Promise<OnlineProfile[]> {
	const profiles = await readApiJson<unknown>(response, url);
	// Local profiles absent from this list are deleted as stale, so a list with
	// an unidentifiable entry must not drive that reconciliation.
	if (
		!Array.isArray(profiles) ||
		!profiles.every((item) => isRecord(item) && typeof item.id === "string")
	) {
		throw new Error(`Unexpected profile list shape from ${url}`);
	}
	return profiles as OnlineProfile[];
}

export function ProfileSyncer({
	auth,
	hub,
}: { auth: { isAuthenticated: boolean; accessToken?: string }; hub: string }) {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
		true,
	);

	const isAuthenticated =
		backend instanceof TauriBackend &&
		Boolean(profile.data) &&
		auth.isAuthenticated &&
		hub === getApiOrigin(profile.data);
	const accessToken = isAuthenticated ? auth.accessToken : undefined;
	const hubUrl = getApiOrigin(profile.data);
	const profileId = profile.data?.id;
	const profileRevision = profile.data?.updated;
	const profileSecure = profile.data?.secure;

	const syncQueueRef = useRef(createProfileSyncQueue());
	const bitCheckDueRef = useRef(
		createIntervalGate(PROFILE_BIT_CHECK_INTERVAL_MS),
	);
	const profileRef = useRef(profile.data);

	useEffect(() => {
		profileRef.current = profile.data;
		if (profile.data && backend instanceof TauriBackend) {
			backend.pushProfile(profile.data);
		} else if (profile.error && backend instanceof TauriBackend) {
			backend.pushProfileError(profile.error);
		}
	}, [profile.data, profile.error, backend]);

	// Signed media URLs change during a pull without changing the revision.
	// biome-ignore lint/correctness/useExhaustiveDependencies: Restart for profile selection and persisted edits, while keeping refreshed media in the ref.
	useEffect(() => {
		if (!(backend instanceof TauriBackend)) {
			console.log("[ProfileSync] Skipping: not TauriBackend");
			return;
		}
		const syncProfile = profileRef.current;
		if (!isAuthenticated || !accessToken || !syncProfile) {
			console.log("[ProfileSync] Skipping: missing auth state", {
				isAuthenticated,
				hasAccessToken: !!accessToken,
			});
			return;
		}
		let disposed = false;
		const subject = backend.auth?.user?.profile.sub;
		const fetchWithDeadline = (url: string, init: RequestInit) => {
			if (!new Headers(init.headers).has("Authorization"))
				return fetchProfileResource(url, init);
			const currentAuth = backend.auth;
			const currentProfile = profileRef.current;
			if (
				disposed ||
				!currentAuth ||
				!currentProfile ||
				currentAuth.user?.profile.sub !== subject ||
				getApiOrigin(backend.profile) !== hub ||
				new URL(url).origin !== new URL(hub).origin
			) {
				throw new Error(
					"The hub session changed during profile synchronization.",
				);
			}
			return fetchProfileResource(url, init, {
				profile: currentProfile,
				auth: currentAuth,
			});
		};

		const isHttpPath = (path?: string | null): boolean => {
			if (!path) return false;
			return path.startsWith("http://") || path.startsWith("https://");
		};

		const isAssetProxyPath = (path?: string | null): boolean => {
			if (!path) return false;
			return (
				path.startsWith("asset://") ||
				path.startsWith("http://asset.localhost/") ||
				path.startsWith("https://asset.localhost/")
			);
		};

		const isLocalFilePath = (path?: string | null): boolean => {
			if (!path) return false;
			if (isAssetProxyPath(path)) return true;
			if (isHttpPath(path)) return false;
			return true;
		};

		const shouldReplaceWithServerImage = (
			localPath?: string | null,
		): boolean => {
			if (!localPath) return true;
			if (isAssetProxyPath(localPath)) return false;
			if (isHttpPath(localPath)) return true;
			return false;
		};

		const getExtension = (path: string): string => {
			const ext = path.split(".").pop()?.toLowerCase() ?? "png";
			if (ext === "jpeg") return "jpg";
			return ext;
		};

		const getUploadExtension = (path: string): string | undefined => {
			const extension = getExtension(path);
			// Legacy image formats must not block synchronization of profile settings.
			return ["webp", "png", "jpg", "gif", "avif"].includes(extension)
				? extension
				: undefined;
		};

		const getContentType = (ext: string): string => {
			switch (ext) {
				case "webp":
					return "image/webp";
				case "jpg":
				case "jpeg":
					return "image/jpeg";
				case "gif":
					return "image/gif";
				case "svg":
					return "image/svg+xml";
				default:
					return "image/png";
			}
		};

		const uploadIconByProfileId = async (
			profileId: string,
			iconField: "icon" | "thumbnail",
			signedUrl: string,
			apiBase: string,
			uploadId?: string | null,
			serverProfileId = profileId,
		): Promise<boolean> => {
			try {
				if (!uploadId)
					throw new Error("The server did not provide an image upload ID.");
				const iconPath = await invoke<string | null>("get_profile_icon_path", {
					profileId,
					field: iconField,
				});
				if (!iconPath) return false;

				const fileData = await invoke<number[]>("read_profile_icon", {
					iconPath,
				});
				const ext = getExtension(iconPath);
				const bytes = new Uint8Array(fileData);

				const headers: Record<string, string> = {
					"Content-Type": getContentType(ext),
				};
				if (isAzureBlobStorageUrl(signedUrl))
					headers["x-ms-blob-type"] = "BlockBlob";
				const uploadResponse = await fetchWithDeadline(signedUrl, {
					method: "PUT",
					headers,
					body: bytes,
				});
				if (!uploadResponse.ok)
					throw new Error(`Image upload failed (${uploadResponse.status}).`);
				await completeMediaUpload(async () => {
					const response = await fetchWithDeadline(
						`${apiBase}/api/v1/profile/${encodeURIComponent(serverProfileId)}`,
						{
							method: "POST",
							headers: {
								"Content-Type": "application/json",
								Authorization: `Bearer ${accessToken}`,
							},
							body: JSON.stringify({ [`${iconField}_upload_id`]: uploadId }),
						},
					);
					if (!response.ok)
						throw new Error(`Image confirmation failed (${response.status}).`);
					return readApiJson<{ upload_pending?: boolean }>(
						response,
						response.url,
					);
				});
				return true;
			} catch (error) {
				console.warn(`Failed to upload ${iconField} for ${profileId}`, error);
				return false;
			}
		};

		const requestProfileMediaUploadUrls = async (
			profileId: string,
			apiBase: string,
			iconExt?: string,
			thumbnailExt?: string,
		): Promise<{
			icon_upload_url?: string | null;
			thumbnail_upload_url?: string | null;
			icon_upload_id?: string | null;
			thumbnail_upload_id?: string | null;
		} | null> => {
			if (!iconExt && !thumbnailExt) {
				return null;
			}

			try {
				const response = await fetchWithDeadline(
					`${apiBase}/api/v1/profile/${encodeURIComponent(profileId)}`,
					{
						method: "POST",
						headers: {
							"Content-Type": "application/json",
							Authorization: `Bearer ${accessToken}`,
						},
						body: JSON.stringify({
							icon_upload_ext: iconExt,
							thumbnail_upload_ext: thumbnailExt,
						}),
					},
				);

				if (!response.ok) {
					const errorBody = await response.text().catch(() => "<no body>");
					console.error(
						"[ProfileSync] Failed to request fallback media upload URLs:",
						profileId,
						response.status,
						errorBody,
					);
					return null;
				}

				return await readApiJson<{
					icon_upload_url?: string | null;
					thumbnail_upload_url?: string | null;
					icon_upload_id?: string | null;
					thumbnail_upload_id?: string | null;
				} | null>(response, response.url);
			} catch (error) {
				console.error(
					"[ProfileSync] Error requesting fallback media upload URLs:",
					profileId,
					error,
				);
				return null;
			}
		};

		/**
		 * Delete a profile locally, handling the case where it may be the current profile.
		 * Switches to another profile first if needed.
		 * Returns true if the deleted profile was the current profile.
		 */
		const deleteProfileLocally = async (
			profileId: string,
		): Promise<boolean> => {
			const currentId = await invoke<string>("get_current_profile_id").catch(
				() => null,
			);
			let wasCurrentProfile = false;

			if (currentId === profileId) {
				wasCurrentProfile = true;
				const allProfiles =
					await invoke<Record<string, { hub_profile: IProfile }>>(
						"get_profiles_raw",
					);
				const otherId = allProfiles
					? Object.keys(allProfiles).find((id) => id !== profileId)
					: undefined;
				if (otherId) {
					await invoke("set_current_profile", { profileId: otherId });
				}
			}

			await invoke("delete_profile", { profileId });
			await appsDB.shortcuts.where("profileId").equals(profileId).delete();
			return wasCurrentProfile;
		};

		const syncProfiles = async () => {
			if (disposed) return;
			let changed = false;
			try {
				console.log("[ProfileSync] Starting profile sync...");

				const baseUrl =
					process.env.NEXT_PUBLIC_API_URL ?? hubUrl ?? "api.flow-like.com";
				const protocol = profileSecure === false ? "http" : "https";
				const apiBase = (
					baseUrl.startsWith("http") ? baseUrl : `${protocol}://${baseUrl}`
				).replace(/\/+$/, "");
				console.log(
					"[ProfileSync] API base:",
					apiBase,
					"hubUrl:",
					hubUrl,
					"secure:",
					profileSecure,
				);

				let rawProfiles =
					await invoke<Record<string, { hub_profile: IProfile }>>(
						"get_profiles_raw",
					);
				console.log(
					"[ProfileSync] Raw profiles from Tauri:",
					rawProfiles ? Object.keys(rawProfiles) : "null",
				);

				// If no local profiles exist, pull from server first (new device scenario)
				if (!rawProfiles || Object.keys(rawProfiles).length === 0) {
					console.log(
						"[ProfileSync] No local profiles — pulling from server first...",
					);
					try {
						const pullResponse = await fetchWithDeadline(
							`${apiBase}/api/v1/profile`,
							{
								method: "GET",
								headers: {
									"Content-Type": "application/json",
									Authorization: `Bearer ${accessToken}`,
								},
							},
						);

						if (pullResponse.ok) {
							const allServerProfiles = await readOnlineProfiles(
								pullResponse,
								pullResponse.url,
							);
							const serverProfiles = allServerProfiles.filter(
								(p) => !p.deleted_at,
							);

							if (serverProfiles.length > 0) {
								console.log(
									"[ProfileSync] Found",
									serverProfiles.length,
									t(
										"profilesOnServerCreatingLocally",
										"profiles on server, creating locally...",
									),
								);
								let firstProfileId: string | null = null;

								for (const onlineProfile of serverProfiles) {
									try {
										await invoke("upsert_profile", {
											profile: toLocalProfile(onlineProfile),
										});
										changed = true;
										if (!firstProfileId) firstProfileId = onlineProfile.id;
									} catch (error) {
										console.error(
											"[ProfileSync] Failed to create profile from server:",
											onlineProfile.id,
											error,
										);
									}

									for (const shortcut of asArray(onlineProfile.shortcuts)) {
										await appsDB.shortcuts.put(shortcut);
									}
								}

								if (firstProfileId) {
									try {
										await invoke("set_current_profile", {
											profileId: firstProfileId,
										});
									} catch (error) {
										console.error(
											"[ProfileSync] Failed to set current profile:",
											error,
										);
									}
								}

								// Re-fetch local profiles after creating from server
								rawProfiles =
									await invoke<Record<string, { hub_profile: IProfile }>>(
										"get_profiles_raw",
									);
								console.log(
									"[ProfileSync] After server pull, local profiles:",
									rawProfiles ? Object.keys(rawProfiles) : "null",
								);
							}
						}
					} catch (error) {
						console.warn(
							"[ProfileSync] Failed to pull server profiles on fresh device:",
							error,
						);
					}

					// If still no profiles after server pull, nothing to sync
					if (!rawProfiles || Object.keys(rawProfiles).length === 0) {
						console.log(
							"[ProfileSync] Still no profiles after server pull, aborting",
						);
						return;
					}
				}

				const visibilityRecords = await appsDB.visibility.toArray();
				const offlineAppIds = new Set(
					visibilityRecords
						.filter((v) => v.visibility === IAppVisibility.Offline)
						.map((v) => v.appId),
				);

				const profileShortcuts = new Map<string, IShortcut[]>();
				for (const p of Object.values(rawProfiles)) {
					const profileId = p.hub_profile.id;
					if (profileId) {
						const shortcuts = await appsDB.shortcuts
							.where("profileId")
							.equals(profileId)
							.toArray();
						profileShortcuts.set(profileId, shortcuts);
					}
				}

				const profilesWithLocalImages: Map<
					string,
					{ icon: boolean; thumbnail: boolean }
				> = new Map();
				const profileLocalImageExts: Map<
					string,
					{ icon?: string; thumbnail?: string }
				> = new Map();

				const profilesToSync = Object.values(rawProfiles).map((p) => {
					const hubProfile = p.hub_profile;
					const filteredApps = hubProfile.apps?.filter(
						(app) => !offlineAppIds.has(app.app_id),
					);

					const hasLocalIcon = isLocalFilePath(hubProfile.icon);
					const hasLocalThumbnail = isLocalFilePath(hubProfile.thumbnail);
					const iconExt =
						hasLocalIcon && hubProfile.icon
							? getUploadExtension(hubProfile.icon)
							: undefined;
					const thumbnailExt =
						hasLocalThumbnail && hubProfile.thumbnail
							? getUploadExtension(hubProfile.thumbnail)
							: undefined;

					if ((hasLocalIcon || hasLocalThumbnail) && hubProfile.id) {
						profilesWithLocalImages.set(hubProfile.id, {
							icon: hasLocalIcon,
							thumbnail: hasLocalThumbnail,
						});
						profileLocalImageExts.set(hubProfile.id, {
							icon: iconExt,
							thumbnail: thumbnailExt,
						});
					}

					const shortcuts = hubProfile.id
						? profileShortcuts.get(hubProfile.id)
						: undefined;

					// Normalized to an explicit-UTC instant so a hub timestamp without a
					// zone is not frozen into the local reading before it is stored.
					const updatedAt = parseDateValue(hubProfile.updated)?.toISOString();
					const createdAt = parseDateValue(hubProfile.created)?.toISOString();

					return {
						id: hubProfile.id,
						name: hubProfile.name,
						description: hubProfile.description,
						icon_upload_ext: iconExt,
						thumbnail_upload_ext: thumbnailExt,
						interests: hubProfile.interests,
						tags: hubProfile.tags,
						theme: hubProfile.theme,
						home_layout: hubProfile.home_layout ?? null,
						home_default_id: hubProfile.home_default_id ?? null,
						hidden_bots: hubProfile.hidden_bots ?? [],
						pinned_bots: hubProfile.pinned_bots ?? [],
						bit_ids: hubProfile.bits,
						apps: filteredApps,
						shortcuts: shortcuts,
						hubs: hubProfile.hubs,
						settings: hubProfile.settings,
						createdAt,
						updatedAt,
					};
				});
				const uploadedRevisions = new Map(
					Object.values(rawProfiles).map(({ hub_profile }) => [
						hub_profile.id,
						hub_profile.updated ?? "",
					]),
				);

				if (profilesToSync.length === 0) {
					console.log("[ProfileSync] No profiles to sync after filtering");
					return;
				}

				console.log(
					"[ProfileSync] Sending",
					profilesToSync.length,
					t("profilesToSync", "profiles to sync:"),
					JSON.stringify(profilesToSync, null, 2),
				);

				const response = await fetchWithDeadline(
					`${apiBase}/api/v1/profile/sync`,
					{
						method: "POST",
						headers: {
							"Content-Type": "application/json",
							Authorization: `Bearer ${accessToken}`,
						},
						body: JSON.stringify(profilesToSync),
					},
				);

				type SyncResult = {
					synced: string[];
					created: Array<{
						local_id: string;
						server_id: string;
						icon_upload_url?: string;
						thumbnail_upload_url?: string;
						icon_upload_id?: string | null;
						thumbnail_upload_id?: string | null;
					}>;
					updated: Array<{
						id: string;
						icon_upload_url?: string;
						thumbnail_upload_url?: string;
						icon_upload_id?: string | null;
						thumbnail_upload_id?: string | null;
					}>;
					skipped: string[];
					deleted: string[];
				};

				let result: SyncResult = {
					synced: [],
					created: [],
					updated: [],
					skipped: [],
					deleted: [],
				};

				if (!response.ok) {
					const errorBody = await response.text().catch(() => "<no body>");
					console.error(
						"[ProfileSync] Sync request failed:",
						response.status,
						response.statusText,
						errorBody,
					);
					return;
				}
				const synced = await readApiJson<Partial<SyncResult> | null>(
					response,
					response.url,
				);
				// Without the created id remaps, the pull below would delete each
				// freshly created profile as stale under its local id.
				if (!isRecord(synced) || !Array.isArray(synced.created)) {
					throw new Error("Unexpected profile sync response shape");
				}
				result = {
					synced: asArray(synced.synced),
					created: synced.created,
					updated: asArray(synced.updated),
					skipped: asArray(synced.skipped),
					deleted: asArray(synced.deleted),
				};
				console.log(
					"[ProfileSync] Sync result:",
					JSON.stringify(result, null, 2),
				);

				// Delete local profiles that the server reports as soft-deleted (tombstones)
				for (const deletedId of result.deleted) {
					console.log(
						"[ProfileSync] Server reports profile as deleted (tombstone):",
						deletedId,
					);
					try {
						await deleteProfileLocally(deletedId);
						changed = true;
					} catch (error) {
						console.error(
							"[ProfileSync] Failed to delete tombstoned profile locally:",
							deletedId,
							error,
						);
					}
				}

				const failedMediaProfiles = new Set<string>();

				for (const created of result.created) {
					console.log(
						"[ProfileSync] Processing created profile:",
						created.local_id,
						"->",
						created.server_id,
					);
					const localImages = profilesWithLocalImages.get(created.local_id);
					if (localImages?.icon && created.icon_upload_url) {
						const saved = await uploadIconByProfileId(
							created.local_id,
							"icon",
							created.icon_upload_url,
							apiBase,
							created.icon_upload_id,
							created.server_id,
						);
						if (!saved) failedMediaProfiles.add(created.server_id);
					}
					if (localImages?.thumbnail && created.thumbnail_upload_url) {
						const saved = await uploadIconByProfileId(
							created.local_id,
							"thumbnail",
							created.thumbnail_upload_url,
							apiBase,
							created.thumbnail_upload_id,
							created.server_id,
						);
						if (!saved) failedMediaProfiles.add(created.server_id);
					}
				}

				for (const updated of result.updated) {
					const localImages = profilesWithLocalImages.get(updated.id);
					if (localImages?.icon && updated.icon_upload_url) {
						const saved = await uploadIconByProfileId(
							updated.id,
							"icon",
							updated.icon_upload_url,
							apiBase,
							updated.icon_upload_id,
						);
						if (!saved) failedMediaProfiles.add(updated.id);
					}
					if (localImages?.thumbnail && updated.thumbnail_upload_url) {
						const saved = await uploadIconByProfileId(
							updated.id,
							"thumbnail",
							updated.thumbnail_upload_url,
							apiBase,
							updated.thumbnail_upload_id,
						);
						if (!saved) failedMediaProfiles.add(updated.id);
					}
				}

				for (const { local_id, server_id } of result.created) {
					console.log(
						"[ProfileSync] Remapping profile ID:",
						local_id,
						"->",
						server_id,
					);
					await invoke("remap_profile_id", {
						localId: local_id,
						serverId: server_id,
					});
					changed = true;
					if (local_id !== server_id) {
						uploadedRevisions.set(
							server_id,
							uploadedRevisions.get(local_id) ?? "",
						);
						uploadedRevisions.delete(local_id);
						const images = profilesWithLocalImages.get(local_id);
						const extensions = profileLocalImageExts.get(local_id);
						if (images) profilesWithLocalImages.set(server_id, images);
						if (extensions) profileLocalImageExts.set(server_id, extensions);
						profilesWithLocalImages.delete(local_id);
						profileLocalImageExts.delete(local_id);
					}
					const shortcuts = await appsDB.shortcuts
						.where("profileId")
						.equals(local_id)
						.toArray();
					for (const shortcut of shortcuts) {
						await appsDB.shortcuts.update(shortcut.id, {
							profileId: server_id,
						});
					}
				}

				// Phase 6: Pull remote state
				console.log(
					"[ProfileSync] Phase 6: Pulling remote profiles from",
					`${apiBase}/api/v1/profile`,
				);
				try {
					const profilesResponse = await fetchWithDeadline(
						`${apiBase}/api/v1/profile`,
						{
							method: "GET",
							headers: {
								"Content-Type": "application/json",
								Authorization: `Bearer ${accessToken}`,
							},
						},
					);

					if (!profilesResponse.ok) {
						const pullErrorBody = await profilesResponse
							.text()
							.catch(() => "<no body>");
						console.error(
							"[ProfileSync] Pull profiles failed:",
							profilesResponse.status,
							pullErrorBody,
						);
						return;
					}

					const allOnlineProfiles = await readOnlineProfiles(
						profilesResponse,
						profilesResponse.url,
					);
					let tombstoneIds = new Set(
						allOnlineProfiles.filter((p) => p.deleted_at).map((p) => p.id),
					);
					let onlineProfiles = allOnlineProfiles.filter((p) => !p.deleted_at);
					let onlineProfilesById = new Map(
						onlineProfiles.map((p) => [p.id, p]),
					);

					let onlineProfileIds = new Set(onlineProfiles.map((p) => p.id));

					// Fallback media sync path:
					// if the bulk sync endpoint returns no upload URLs, backfill media for profiles
					// that still have local files but missing media on the server.
					let fallbackMediaChanged = false;
					for (const [profileId, localImages] of profilesWithLocalImages) {
						if (failedMediaProfiles.has(profileId)) continue;
						const remoteProfile = onlineProfilesById.get(profileId);
						if (!remoteProfile) continue;

						const localExts = profileLocalImageExts.get(profileId);
						const needsIconUpload =
							localImages.icon && !remoteProfile.icon && !!localExts?.icon;
						const needsThumbnailUpload =
							localImages.thumbnail &&
							!remoteProfile.thumbnail &&
							!!localExts?.thumbnail;

						if (!needsIconUpload && !needsThumbnailUpload) continue;

						console.log(
							"[ProfileSync] Fallback media upload requested for profile:",
							profileId,
							"needsIconUpload:",
							needsIconUpload,
							"needsThumbnailUpload:",
							needsThumbnailUpload,
						);

						const fallbackUrls = await requestProfileMediaUploadUrls(
							profileId,
							apiBase,
							needsIconUpload ? localExts?.icon : undefined,
							needsThumbnailUpload ? localExts?.thumbnail : undefined,
						);
						if (!fallbackUrls) continue;

						if (needsIconUpload && fallbackUrls.icon_upload_url) {
							const saved = await uploadIconByProfileId(
								profileId,
								"icon",
								fallbackUrls.icon_upload_url,
								apiBase,
								fallbackUrls.icon_upload_id,
							);
							fallbackMediaChanged ||= saved;
						}
						if (needsThumbnailUpload && fallbackUrls.thumbnail_upload_url) {
							const saved = await uploadIconByProfileId(
								profileId,
								"thumbnail",
								fallbackUrls.thumbnail_upload_url,
								apiBase,
								fallbackUrls.thumbnail_upload_id,
							);
							fallbackMediaChanged ||= saved;
						}
					}

					if (fallbackMediaChanged) {
						// Read signed image URLs after confirmation; the mutation returns storage IDs.
						const refreshed = await fetchWithDeadline(
							`${apiBase}/api/v1/profile`,
							{
								method: "GET",
								headers: { Authorization: `Bearer ${accessToken}` },
							},
						);
						if (!refreshed.ok)
							throw new Error("Could not refresh uploaded profile images.");
						const freshProfiles = await readOnlineProfiles(
							refreshed,
							refreshed.url,
						);
						onlineProfiles = freshProfiles.filter((item) => !item.deleted_at);
						onlineProfilesById = new Map(
							onlineProfiles.map((item) => [item.id, item]),
						);
						onlineProfileIds = new Set(onlineProfiles.map((item) => item.id));
						tombstoneIds = new Set(
							freshProfiles
								.filter((item) => item.deleted_at)
								.map((item) => item.id),
						);
					}

					const currentLocalProfiles =
						await invoke<Record<string, { hub_profile: IProfile }>>(
							"get_profiles_raw",
						);
					let deletedCurrentProfile = false;

					if (currentLocalProfiles) {
						for (const localProfileId of Object.keys(currentLocalProfiles)) {
							const localProfile = currentLocalProfiles[localProfileId];

							// Delete if the server reports this profile as tombstoned
							const isTombstoned = tombstoneIds.has(localProfileId);
							// Delete if this profile has online apps but no longer exists on the server
							const hasOnlineApps = localProfile.hub_profile.apps?.some(
								(app) => !offlineAppIds.has(app.app_id),
							);
							const isStale =
								hasOnlineApps && !onlineProfileIds.has(localProfileId);

							if (isTombstoned || isStale) {
								console.log(
									"[ProfileSync] Deleting local profile:",
									localProfileId,
									isTombstoned ? "(tombstoned)" : "(stale)",
								);
								try {
									const wasCurrent = await deleteProfileLocally(localProfileId);
									changed = true;
									if (wasCurrent) deletedCurrentProfile = true;
								} catch (error) {
									console.error(
										"[ProfileSync] Failed to delete local profile:",
										localProfileId,
										error,
									);
								}
							}
						}
					}

					const remainingProfiles =
						await invoke<Record<string, { hub_profile: IProfile }>>(
							"get_profiles_raw",
						);

					if (
						(!remainingProfiles ||
							Object.keys(remainingProfiles).length === 0) &&
						onlineProfiles.length === 0
					) {
						if (typeof window !== "undefined") {
							window.location.href = "/onboarding";
						}
						return;
					}

					if (
						deletedCurrentProfile &&
						remainingProfiles &&
						Object.keys(remainingProfiles).length > 0
					) {
						const firstProfileId = Object.keys(remainingProfiles)[0];
						try {
							await invoke("set_current_profile", {
								profileId: firstProfileId,
							});
						} catch (error) {
							console.error("Failed to switch profile:", error);
						}
					}

					// Create or merge profiles from server
					const latestLocal =
						await invoke<
							Record<
								string,
								{
									hub_profile: IProfile;
									execution_settings: unknown;
									updated: string;
									created: string;
								}
							>
						>("get_profiles_raw");

					for (const onlineProfile of onlineProfiles) {
						if (disposed) return;
						const localProfile = latestLocal?.[onlineProfile.id];

						if (!localProfile) {
							console.log(
								"[ProfileSync] Creating local profile from remote:",
								onlineProfile.id,
								onlineProfile.name,
							);
							try {
								await invoke("upsert_profile", {
									profile: toLocalProfile(onlineProfile),
								});
								changed = true;
							} catch (error) {
								console.error(
									"[ProfileSync] Failed to create local profile:",
									onlineProfile.id,
									error,
								);
							}
						} else {
							const expectedUpdated =
								uploadedRevisions.get(onlineProfile.id) ??
								localProfile.hub_profile.updated ??
								"";
							// Merge: update existing local profile if server is newer
							const serverTime =
								parseDateValue(onlineProfile.updated_at)?.getTime() ?? 0;
							const localTime =
								parseDateValue(
									localProfile.hub_profile.updated || localProfile.updated || 0,
								)?.getTime() ?? 0;

							if (serverTime > localTime) {
								console.log(
									"[ProfileSync] Merging server profile into local:",
									onlineProfile.id,
									onlineProfile.name,
									"(server:",
									onlineProfile.updated_at,
									"local:",
									localProfile.hub_profile.updated,
									")",
								);

								mergeRemoteProfileMetadata(
									localProfile,
									onlineProfile,
									failedMediaProfiles.has(onlineProfile.id),
									offlineAppIds,
								);

								if (
									shouldReplaceWithServerImage(localProfile.hub_profile.icon) &&
									onlineProfile.icon
								) {
									localProfile.hub_profile.icon = onlineProfile.icon;
								}
								if (
									shouldReplaceWithServerImage(
										localProfile.hub_profile.thumbnail,
									) &&
									onlineProfile.thumbnail
								) {
									localProfile.hub_profile.thumbnail = onlineProfile.thumbnail;
								}

								try {
									// A rejected merge still advances the local revision.
									changed = true;
									const applied = await invoke<boolean>(
										"merge_synced_profile",
										{
											profile: localProfile,
											expectedUpdated,
											remoteUpdated: onlineProfile.updated_at,
										},
									);
									if (!applied) {
										if (!disposed) {
											void syncQueueRef.current.request(syncProfiles, true);
										}
										continue;
									}
								} catch (error) {
									console.error(
										"[ProfileSync] Failed to merge profile:",
										onlineProfile.id,
										error,
									);
								}
							} else {
								// Local is newer or same — only update icon URLs if needed
								let needsUpdate = false;
								if (
									onlineProfile.icon &&
									shouldReplaceWithServerImage(localProfile.hub_profile.icon) &&
									!storedSignedImageIsCurrent(
										localProfile.hub_profile.icon,
										onlineProfile.icon,
									)
								) {
									localProfile.hub_profile.icon = onlineProfile.icon;
									needsUpdate = true;
								}
								if (
									onlineProfile.thumbnail &&
									shouldReplaceWithServerImage(
										localProfile.hub_profile.thumbnail,
									) &&
									!storedSignedImageIsCurrent(
										localProfile.hub_profile.thumbnail,
										onlineProfile.thumbnail,
									)
								) {
									localProfile.hub_profile.thumbnail = onlineProfile.thumbnail;
									needsUpdate = true;
								}
								if (
									needsUpdate ||
									localProfile.hub_profile.updated !== expectedUpdated
								) {
									changed = true;
									const applied = await invoke<boolean>(
										"merge_synced_profile",
										{
											profile: localProfile,
											expectedUpdated,
											remoteUpdated: onlineProfile.updated_at,
										},
									);
									if (!applied) {
										if (!disposed) {
											void syncQueueRef.current.request(syncProfiles, true);
										}
										continue;
									}
								}
							}
						}

						// Sync shortcuts
						if (Array.isArray(onlineProfile.shortcuts)) {
							const localShortcuts = await appsDB.shortcuts
								.where("profileId")
								.equals(onlineProfile.id)
								.toArray();
							const onlineShortcutMap = new Map(
								onlineProfile.shortcuts.map((s) => [s.id, s]),
							);
							for (const onlineShortcut of onlineProfile.shortcuts) {
								await appsDB.shortcuts.put(onlineShortcut);
							}
							for (const localShortcut of localShortcuts) {
								if (!onlineShortcutMap.has(localShortcut.id)) {
									await appsDB.shortcuts.delete(localShortcut.id);
								}
							}
						}
					}

					// If the current profile was deleted and we created new profiles from server, switch to the first one
					if (deletedCurrentProfile) {
						const finalProfiles =
							await invoke<Record<string, { hub_profile: IProfile }>>(
								"get_profiles_raw",
							);
						if (finalProfiles && Object.keys(finalProfiles).length > 0) {
							const firstProfileId = Object.keys(finalProfiles)[0];
							try {
								await invoke("set_current_profile", {
									profileId: firstProfileId,
								});
							} catch (error) {
								console.error(
									"[ProfileSync] Failed to set current profile after merge:",
									error,
								);
							}
						}
					}

					if (disposed) return;
					if (bitCheckDueRef.current()) {
						try {
							const customBitsResponse = await fetchWithDeadline(
								`${apiBase}/api/v1/user/bits?device_models=true`,
								{
									method: "GET",
									headers: { Authorization: `Bearer ${accessToken}` },
								},
							);
							if (!customBitsResponse.ok) {
								throw new Error("Could not check the custom bit library.");
							}
							const customBits: unknown = await customBitsResponse.json();
							if (!Array.isArray(customBits)) {
								throw new Error("The custom bit library response is invalid.");
							}
							const remoteCustomBitIds = customBits.map((bit: unknown) => {
								if (
									!isRecord(bit) ||
									typeof bit.id !== "string" ||
									!bit.id.trim()
								) {
									throw new Error(
										"The custom bit library response is invalid.",
									);
								}
								return bit.id;
							});
							if (disposed) return;
							const prunedBits = await invoke<boolean>(
								"prune_missing_profile_bits",
								{ hub: apiBase, remoteCustomBitIds },
							);
							if (prunedBits) changed = true;
							if (prunedBits && !disposed) {
								void syncQueueRef.current.request(syncProfiles, true);
							}
						} catch (error) {
							console.warn("Failed to remove missing profile bits:", error);
						}
					}

					console.log("[ProfileSync] Profile sync complete");
				} catch (error) {
					console.warn("Failed to pull remote profiles:", error);
				}
			} catch (error) {
				console.error("[ProfileSync] Failed to sync profiles:", error);
			} finally {
				// A profile read resolves each of its bits against the hub, so an
				// unchanged sync must not trigger one.
				if (changed)
					await backend.queryClient?.invalidateQueries({
						predicate: ({ queryKey }) =>
							[
								"getProfile",
								"getProfiles",
								"getSettingsProfile",
								"getAllSettingsProfiles",
							].includes(String(queryKey[0])),
					});
			}
		};

		const syncQueue = syncQueueRef.current;
		void syncQueue.request(syncProfiles, true);

		const interval = setInterval(() => {
			void syncQueue.request(syncProfiles);
		}, 60_000);
		const requestSync = () => {
			void syncQueue.request(syncProfiles, true);
		};
		const syncOnFocus = () => {
			void syncQueue.request(syncProfiles);
		};
		window.addEventListener("flow-like:profile-sync", requestSync);
		window.addEventListener("online", requestSync);
		window.addEventListener("focus", syncOnFocus);
		return () => {
			disposed = true;
			clearInterval(interval);
			syncQueue.cancel(syncProfiles);
			window.removeEventListener("flow-like:profile-sync", requestSync);
			window.removeEventListener("online", requestSync);
			window.removeEventListener("focus", syncOnFocus);
		};
	}, [
		backend,
		isAuthenticated,
		accessToken,
		hubUrl,
		hub,
		profileId,
		profileRevision,
		profileSecure,
		t,
	]);

	return null;
}
