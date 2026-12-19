import {
	type AppCommentsResponse,
	type IApp,
	type IAppCategory,
	type IAppState,
	IAppVisibility,
	type IBoard,
	IExecutionStage,
	ILogLevel,
	type IMetadata,
	type IPurchaseResponse,
	type UpsertAppCommentRequest,
	type UpsertAppCommentResponse,
	discardOfflineSyncForApp,
	injectDataFunction,
	offlineSyncDB,
} from "@flow-like/flow-like-ui";
import type { IGroup } from "@flow-like/flow-like-ui";
import {
	exploreRequestPath,
	exploreSearchRequestPath,
	parseExploreSearch,
	parseResolvedExplore,
	toExploreError,
} from "@flow-like/flow-like-ui/components/store/explore/explore-model";
import type {
	ExploreQuery,
	ExploreSearchQuery,
	ExploreSearchResponse,
	ResolvedExplore,
} from "@flow-like/flow-like-ui/components/store/explore/explore-types";
import { fetchAllAppPages } from "@flow-like/flow-like-ui/lib/app-listing";
import { uploadArtwork } from "@flow-like/flow-like-ui/lib/artwork-upload";
import {
	type IForkJobView,
	resolveOnlineFork,
} from "@flow-like/flow-like-ui/lib/fork-job";
import type { IAppLegalLinks } from "@flow-like/flow-like-ui/lib/legal-links";
import { usablePackagePins } from "@flow-like/flow-like-ui/lib/package-license";
import { asArray, isRecord } from "@flow-like/flow-like-ui/lib/response-shape";
import type { IAppSearchSort } from "@flow-like/flow-like-ui/lib/schema/app/app-search-query";
import type {
	IBeginOfflineForkBody,
	IBeginOfflineForkResponse,
	IForkPolicy,
	IForkPreviewResponse,
	IForkPreviewTarget,
	IForkSettings,
	IOnlineForkBody,
	IOnlineForkResponse,
	ISignedFile,
	IUpstreamRequest,
	IUpstreamReview,
} from "@flow-like/flow-like-ui/lib/schema/app/fork";
import {
	type IAppShowcase,
	type IAppShowcaseSettings,
	emptyShowcase,
	mergeShowcaseSettings,
	normalizeShowcase,
} from "@flow-like/flow-like-ui/lib/schema/app/showcase";
import type { AppPackage } from "@flow-like/flow-like-ui/lib/schema/wasm";
import {
	hasExpiredAssetUrl,
	mergeMetadataMedia,
	stabilizeMetadata,
	stabilizeMetadataEntries,
} from "@flow-like/flow-like-ui/lib/stable-asset-url";
import type { IMediaItem } from "@flow-like/flow-like-ui/state/backend-state/app-state";
import { createId } from "@paralleldrive/cuid2";
import { invoke } from "@tauri-apps/api/core";
import { dirname } from "@tauri-apps/api/path";
import { mkdir, writeFile } from "@tauri-apps/plugin-fs";
import { fetcher, put } from "../../lib/api";
import type { ApiResponseError } from "../../lib/api-error";
import { isMissingResourceError } from "../../lib/api-error";
import { appsDB } from "../../lib/apps-db";
import { HUB_REFRESH_TIMEOUT_MS } from "../../lib/request-deadline";
import type { TauriBackend } from "../tauri-provider";
import { commandSyncHasPendingMutation } from "./command-sync";

/**
 * Orders app entries by id so the local listing and the remote-merged listing
 * agree. Without it the two produce the same apps in different orders, which
 * reads as a change to the query cache and reshuffles the library on every sync.
 */
function sortAppEntries(
	entries: [IApp, IMetadata | undefined][],
): [IApp, IMetadata | undefined][] {
	return stabilizeMetadataEntries(entries).sort(([a], [b]) =>
		a.id.localeCompare(b.id),
	);
}

function isAppEntry(entry: unknown): entry is [IApp, IMetadata | undefined] {
	if (!Array.isArray(entry)) return false;
	const [app, meta] = entry;
	return (
		isRecord(app) &&
		typeof app.id === "string" &&
		(meta === undefined || meta === null || isRecord(meta))
	);
}

const APP_MEDIA_EXTENSION = "webp";
const LOCAL_ASSET_URL_PREFIXES = [
	"asset://localhost/",
	"http://asset.localhost/",
];

async function encodeAppMedia(file: File, item: IMediaItem): Promise<File> {
	try {
		const webp = await invoke<ArrayBuffer>(
			"encode_app_media",
			new Uint8Array(await file.arrayBuffer()),
		);
		return new File([webp], `${item}.${APP_MEDIA_EXTENSION}`, {
			type: "image/webp",
		});
	} catch (error) {
		const reason =
			isRecord(error) && typeof error.error === "string"
				? error.error
				: String(error);
		throw new Error(`Could not use ${file.name} as the ${item}: ${reason}`);
	}
}

/** The file a local store's upload URL names, in the platform's own path form. */
function localAssetPath(url: string): string | undefined {
	const prefix = LOCAL_ASSET_URL_PREFIXES.find((entry) =>
		url.startsWith(entry),
	);
	return prefix ? decodeURIComponent(url.slice(prefix.length)) : undefined;
}

function remoteAppEntries(
	entries: [IApp, IMetadata | undefined][] | undefined,
): [IApp, IMetadata | undefined][] {
	return asArray(entries).filter(isAppEntry);
}

/**
 * The native copy of a cloud app holds the artwork signature from the day it
 * was first cached, long dead. That copy is the interim answer while the remote
 * sync runs, so every refetch swapped each card's artwork for its placeholder
 * and back. Media the cache already shows stays until the sync answers, as long
 * as it is still valid.
 */
function withShownMedia(
	local: [IApp, IMetadata | undefined][],
	shown: [IApp, IMetadata | undefined][] | undefined,
): [IApp, IMetadata | undefined][] {
	const shownMeta = new Map(
		remoteAppEntries(shown).map(([app, meta]) => [app.id, meta]),
	);
	if (shownMeta.size === 0) return local;
	return local.map((entry) => {
		const [app, meta] = entry;
		const known = shownMeta.get(app.id);
		if (
			!meta ||
			!known ||
			hasExpiredAssetUrl([known.icon, known.thumbnail, known.preview_media])
		) {
			return entry;
		}
		const merged = mergeMetadataMedia(meta, known);
		return merged === meta ? entry : [app, merged];
	});
}

function expectRemoteApp(app: IApp | undefined, appId: string): IApp {
	if (isRecord(app) && typeof app.id === "string") return app;
	throw new Error(`Unexpected response for app ${appId}: not an app record`);
}

function normalizeGroup(group: IGroup | undefined): IGroup | undefined {
	if (!isRecord(group) || typeof group.id !== "string") return undefined;
	return { ...group, members: asArray(group.members) };
}

function normalizeGroups(groups: IGroup[] | undefined): IGroup[] {
	return asArray(groups).flatMap((group) => normalizeGroup(group) ?? []);
}

/** A project pin as the hub lists it, expired ones included. */
export type RemoteAppPackage = Pick<AppPackage, "packageId" | "version"> &
	Partial<Pick<AppPackage, "packageName" | "license">>;

/** One sync with the hub. `refused`: the hub does not list the app's pins to this session. */
interface RemotePinSync {
	readonly packages: RemoteAppPackage[];
	readonly refused: boolean;
}

const REMOTE_PINS_SYNC_MS = 30_000;

const remotePackageSyncs = new Map<string, Promise<RemotePinSync>>();

/**
 * The hub's pins of an online app, the usable ones mirrored into the local
 * manifest that the native catalog and widget provider read. Empty when
 * offline, signed out or the hub fails or refuses.
 */
export async function syncRemoteAppPackages(
	backend: TauriBackend,
	appId: string,
): Promise<RemoteAppPackage[]> {
	return (await syncRemotePinListing(backend, appId)).packages;
}

/** Concurrent calls for one app share a sync. */
function syncRemotePinListing(
	backend: TauriBackend,
	appId: string,
): Promise<RemotePinSync> {
	const pending = remotePackageSyncs.get(appId);
	if (pending) return pending;
	const sync = mirrorRemoteAppPackages(backend, appId).finally(() => {
		remotePackageSyncs.delete(appId);
	});
	remotePackageSyncs.set(appId, sync);
	return sync;
}

async function mirrorRemoteAppPackages(
	backend: TauriBackend,
	appId: string,
): Promise<RemotePinSync> {
	const { profile, auth, appState } = backend;
	if (
		!profile ||
		!auth?.isAuthenticated ||
		!appState.addPackage ||
		!appState.removePackage
	) {
		return { packages: [], refused: false };
	}
	try {
		if (await backend.isOffline(appId)) return { packages: [], refused: false };
		const [remotePackages, localPins] = await Promise.all([
			fetcher<RemoteAppPackage[]>(
				profile,
				`apps/${appId}/packages`,
				{ timeoutMs: HUB_REFRESH_TIMEOUT_MS },
				auth,
			),
			invoke<Record<string, string>>("app_list_packages", { appId }),
		]);
		if (!Array.isArray(remotePackages)) {
			throw new Error(
				`The hub packages of app ${appId} were not a list (${typeof remotePackages})`,
			);
		}
		const remotePins = new Map(
			Object.entries(usablePackagePins(remotePackages)),
		);
		// One write at a time: each loads and saves the whole local manifest.
		for (const [packageId, version] of remotePins) {
			if (localPins[packageId] !== version) {
				await appState.addPackage(appId, packageId, version);
			}
		}
		for (const packageId of Object.keys(localPins)) {
			if (!remotePins.has(packageId)) {
				await appState.removePackage(appId, packageId);
			}
		}
		return { packages: remotePackages, refused: false };
	} catch (error) {
		// Listing the pins needs ReadBoards, so a 403 is what a plain member gets.
		if ((error as Partial<ApiResponseError>)?.status === 403) {
			return { packages: [], refused: true };
		}
		console.warn(
			`Failed to sync the hub packages of app ${appId} into its local pins:`,
			error,
		);
		return { packages: [], refused: false };
	}
}

export class AppState implements IAppState {
	/** The server record each local copy was last mirrored from, so an unchanged app is not rewritten. */
	private readonly mirrored = new Map<string, string>();

	constructor(private readonly backend: TauriBackend) {}

	private getRemoteAuth() {
		return this.backend.auth?.isAuthenticated ? this.backend.auth : undefined;
	}

	private hasRemoteAccessToken() {
		return Boolean(
			this.backend.auth?.isAuthenticated &&
				this.backend.auth.user?.access_token,
		);
	}

	private async fetchRemoteApp(appId: string): Promise<IApp> {
		if (!this.backend.profile) {
			throw new Error("Profile not set. Cannot get app.");
		}

		const remoteData = expectRemoteApp(
			await fetcher<IApp>(
				this.backend.profile,
				`apps/${appId}`,
				undefined,
				this.getRemoteAuth(),
			),
			appId,
		);

		try {
			await invoke("update_app", {
				app: remoteData,
			});
		} catch (error) {
			console.warn("Failed to cache remote app locally:", error);
		}

		try {
			await appsDB.visibility.put({
				visibility: remoteData.visibility ?? IAppVisibility.Private,
				appId: remoteData.id,
			});
		} catch (error) {
			console.warn("Failed to cache remote app visibility:", error);
		}

		return remoteData;
	}

	private async fetchRemoteAppMeta(
		appId: string,
		language?: string,
	): Promise<IMetadata> {
		if (!this.backend.profile) {
			throw new Error("Profile not set. Cannot get app meta.");
		}

		const fetchedMeta = await fetcher<IMetadata>(
			this.backend.profile,
			`apps/${appId}/meta?language=${language ?? "en"}`,
			undefined,
			this.getRemoteAuth(),
		);
		if (!isRecord(fetchedMeta)) {
			throw new Error(
				`Unexpected response for app ${appId} metadata: not a metadata record`,
			);
		}
		const remoteMeta = stabilizeMetadata(fetchedMeta);

		try {
			// This mirrors metadata we just read from the server, not a local
			// edit — keep its real `updated_at` rather than stamping the sync
			// time, or "recent" sort would reorder on every background refresh.
			await invoke("push_app_meta", {
				appId,
				metadata: remoteMeta,
				language,
				preserveUpdatedAt: true,
			});
		} catch (error) {
			console.warn("Failed to cache remote app metadata locally:", error);
		}

		return remoteMeta;
	}

	private normalizeAppCommentsResponse(response: {
		comments: Array<{
			id: string;
			text: string;
			rating: number;
			userId?: string;
			user_id?: string;
			userName?: string | null;
			user_name?: string | null;
			userAvatar?: string | null;
			user_avatar?: string | null;
			createdAt?: string;
			created_at?: string;
			updatedAt?: string;
			updated_at?: string;
		}>;
		total: number;
		offset: number;
		limit: number;
	}): AppCommentsResponse {
		return {
			comments: response.comments.map((comment) => ({
				id: comment.id,
				text: comment.text,
				rating: comment.rating,
				userId: comment.userId ?? comment.user_id ?? "",
				userName: comment.userName ?? comment.user_name ?? undefined,
				userAvatar: comment.userAvatar ?? comment.user_avatar ?? undefined,
				createdAt: comment.createdAt ?? comment.created_at ?? "",
				updatedAt: comment.updatedAt ?? comment.updated_at ?? "",
			})),
			total: response.total,
			offset: response.offset,
			limit: response.limit,
		};
	}

	async createApp(
		metadata: IMetadata,
		bits: string[],
		online: boolean,
		template?: IBoard,
	): Promise<IApp> {
		let appId: string | undefined;
		if (online && !this.backend.profile) {
			throw new Error(
				"Cannot create an online project yet — your profile is still loading. Please try again in a moment.",
			);
		}
		if (online && this.backend.profile) {
			const app: IApp = await put(
				this.backend.profile,
				"apps/new",
				{
					meta: metadata,
					bits: bits,
				},
				this.backend.auth,
			);

			await appsDB.visibility.put({
				visibility: IAppVisibility.Private,
				appId: app.id,
			});

			appId = app.id;
		}

		const app: IApp = await invoke("create_app", {
			metadata: metadata,
			bits: bits,
			id: appId,
		});

		if (appId) {
			await invoke("update_app", {
				app: { ...app, visibility: IAppVisibility.Private },
			});
		}

		if (!online) {
			await appsDB.visibility.put({
				visibility: IAppVisibility.Offline,
				appId: app.id,
			});
		}

		await this.backend.boardState.upsertBoard(
			app.id,
			createId(),
			template?.name ?? "Initial Board",
			template?.description ?? "A blank canvas ready for your ideas",
			ILogLevel.Info,
			IExecutionStage.Dev,
			template?.execution_mode,
			template,
		);

		return app;
	}

	/**
	 * True when the server no longer holds this app for this user. Deleting an app
	 * that is already gone answers 404, or 403 once its membership row cascaded away
	 * with it. A plain 403 also covers "member, but not the owner", so that case is
	 * settled by re-reading the app: a copy the user can still read is still there.
	 */
	private async isRemoteAppGone(
		appId: string,
		error: unknown,
	): Promise<boolean> {
		if (isMissingResourceError(error)) return true;
		if ((error as Partial<ApiResponseError>)?.status !== 403) return false;
		if (!this.backend.profile) return false;

		try {
			await fetcher(
				this.backend.profile,
				`apps/${appId}`,
				undefined,
				this.getRemoteAuth(),
			);
			return false;
		} catch (probe) {
			const status = (probe as Partial<ApiResponseError>)?.status;
			return status === 403 || status === 404 || status === 410;
		}
	}

	async deleteApp(appId: string): Promise<void> {
		const isOffline = await this.backend.isOffline(appId);
		if (isOffline) {
			await this.wipeLocalApp(appId, "app-deleted");
			return;
		}

		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.backend.queryClient
		) {
			throw new Error(
				"Profile, auth or query client not set. Cannot delete app.",
			);
		}

		try {
			await fetcher(
				this.backend.profile,
				`apps/${appId}`,
				{
					method: "DELETE",
				},
				this.backend.auth,
			);
		} catch (error) {
			// An app deleted elsewhere leaves the device holding the only copy, and the
			// server can never accept a delete for it again. Aborting here would strand
			// that copy forever, so a "there is nothing here" answer still clears it.
			if (!(await this.isRemoteAppGone(appId, error))) throw error;
			console.warn(
				`App ${appId} no longer exists on the server, removing the local copy only.`,
			);
		}

		await this.wipeLocalApp(appId, "app-deleted");
	}

	/**
	 * Drop this device's copy of an app it no longer has access to.
	 *
	 * `delete_app` clears the manifest, the project store and the profile
	 * entries, but not the sync outbox — and age-based cleanup never reclaims a
	 * row that still holds commands, so queued board edits for a project that
	 * is gone would stay queued forever.
	 */
	private async wipeLocalApp(appId: string, reason: string): Promise<void> {
		await invoke("delete_app", {
			appId: appId,
		});
		try {
			await discardOfflineSyncForApp(appId, reason);
		} catch (error) {
			console.warn(
				`Failed to clear queued offline edits for app ${appId}:`,
				error,
			);
		}
		try {
			await this.backend.offlineWritesState?.forgetApp(
				appId,
				reason === "app-deleted",
			);
		} catch (error) {
			console.warn(
				`Failed to forget offline table copies and queued changes for app ${appId}:`,
				error,
			);
		}
	}

	async leaveApp(appId: string): Promise<void> {
		if (await this.backend.isLocalOnly(appId)) {
			throw new Error(
				`App ${appId} is local-only. There is no team to leave — delete it instead.`,
			);
		}

		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth not set. Cannot leave app.");
		}

		const sub = this.backend.auth.user?.profile.sub;
		if (!sub) {
			throw new Error("No signed-in user. Cannot leave app.");
		}

		try {
			await fetcher(
				this.backend.profile,
				`apps/${appId}/team/${sub}`,
				{
					method: "DELETE",
				},
				this.backend.auth,
			);
		} catch (error) {
			// A membership that is already gone — revoked elsewhere, or the app
			// itself deleted — leaves the device holding a copy it can no longer
			// sync. Refusing to clean up would strand it, so "there is nothing
			// here" still counts as having left.
			if (!isMissingResourceError(error)) throw error;
			console.warn(
				`Membership for app ${appId} no longer exists, removing the local copy only.`,
			);
		}

		// The same local wipe a delete performs: a copy kept here could never
		// sync again, and the hub now answers 403 to everything it holds.
		await this.wipeLocalApp(appId, "app-left");
	}

	async searchApps(
		id?: string,
		query?: string,
		language?: string,
		category?: IAppCategory,
		author?: string,
		sort?: IAppSearchSort,
		tag?: string,
		offset?: number,
		limit?: number,
	): Promise<[IApp, IMetadata | undefined][]> {
		if (!this.backend.profile) {
			return [];
		}

		const queryParams: Record<string, string> = {};

		if (id) queryParams.id = id;
		if (query) queryParams.query = query;
		if (language) queryParams.language = language;
		if (category) queryParams.category = category;
		if (author) queryParams.author = author;
		if (sort) queryParams.sort = sort;
		if (tag) queryParams.tag = tag;
		if (offset) queryParams.offset = offset.toString();
		if (limit) queryParams.limit = limit.toString();

		const length = Array.from(Object.values(queryParams)).length;
		if (length === 0) {
			return this.getApps();
		}

		return stabilizeMetadataEntries(
			remoteAppEntries(
				await fetcher<[IApp, IMetadata | undefined][]>(
					this.backend.profile,
					`apps/search?${new URLSearchParams(queryParams)}`,
					undefined,
					this.backend.auth,
				),
			),
		);
	}

	private async fetchExplore(path: string): Promise<unknown> {
		if (!this.backend.profile) {
			throw new Error("Explore needs a hub connection");
		}
		try {
			return await fetcher<unknown>(
				this.backend.profile,
				path,
				undefined,
				this.backend.auth,
			);
		} catch (error) {
			throw toExploreError(error);
		}
	}

	async getExplore(query: ExploreQuery): Promise<ResolvedExplore> {
		return parseResolvedExplore(
			await this.fetchExplore(exploreRequestPath(query, "desktop")),
		);
	}

	async searchExplore(
		query: ExploreSearchQuery,
	): Promise<ExploreSearchResponse> {
		return parseExploreSearch(
			await this.fetchExplore(exploreSearchRequestPath(query, "desktop")),
		);
	}

	async getStoreGroups(offset?: number, limit?: number): Promise<IGroup[]> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}
		const params = new URLSearchParams();
		if (offset !== undefined) params.set("offset", offset.toString());
		if (limit !== undefined) params.set("limit", limit.toString());
		return normalizeGroups(
			await fetcher<IGroup[]>(
				this.backend.profile,
				`store/groups?${params}`,
				undefined,
				this.backend.auth,
			),
		);
	}

	async getStoreGroup(groupId: string): Promise<IGroup> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}
		const group = normalizeGroup(
			await fetcher<IGroup>(
				this.backend.profile,
				`store/groups/${groupId}`,
				undefined,
				this.backend.auth,
			),
		);
		if (!group) {
			throw new Error(
				`Unexpected response for store group ${groupId}: not a group record`,
			);
		}
		return group;
	}

	async getMyGroups(): Promise<IGroup[]> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}
		return normalizeGroups(
			await fetcher<IGroup[]>(
				this.backend.profile,
				"user/groups",
				undefined,
				this.backend.auth,
			),
		);
	}

	private async cacheRemoteApps(
		entries: [IApp, IMetadata | undefined][],
		localIds: ReadonlySet<string>,
	): Promise<void> {
		for (const [app, meta] of entries) {
			const signature = JSON.stringify([app, meta ?? null]);
			if (localIds.has(app.id) && this.mirrored.get(app.id) === signature)
				continue;
			this.mirrored.set(app.id, signature);
			const forget = () => this.mirrored.delete(app.id);
			appsDB.visibility
				.put({
					visibility: app.visibility ?? IAppVisibility.Private,
					appId: app.id,
				})
				.catch(forget);

			if (localIds.has(app.id)) {
				invoke("update_app", { app }).catch(forget);
				if (meta)
					invoke("push_app_meta", {
						appId: app.id,
						metadata: meta,
						preserveUpdatedAt: true,
					}).catch(forget);
				continue;
			}

			if (!meta) continue;
			try {
				await invoke("create_app", {
					metadata: meta,
					bits: app.bits,
					id: app.id,
					addToProfile: false,
				});
				// Keep the server's visibility and timestamps after creating the local copy.
				await invoke("update_app", { app });
			} catch (error) {
				forget();
				console.warn(`Failed to cache remote app ${app.id} locally:`, error);
			}
		}
	}

	async getApps(): Promise<[IApp, IMetadata | undefined][]> {
		const localApps = sortAppEntries(
			await invoke<[IApp, IMetadata | undefined][]>("get_apps"),
		);

		if (
			!this?.backend?.queryClient ||
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			return localApps;
		}
		const profile = this.backend.profile;

		const syncRemote = async () => {
			const mergedData = new Map<string, [IApp, IMetadata | undefined]>();

			const remoteData = await fetchAllAppPages((offset, limit) =>
				fetcher<[IApp, IMetadata | undefined][]>(
					profile,
					`apps?offset=${offset}&limit=${limit}`,
					undefined,
					this.backend.auth,
				),
			);

			for (const [app, meta] of remoteData) {
				const exists = localApps.find(([localApp]) => localApp.id === app.id);
				if (exists) {
					// Keep the local metadata record: it is the copy the rest of the
					// app treats as authoritative, and adopting the remote names and
					// timestamps here reorders the library on every sync.
					//
					// Media cannot come from it. `push_app_meta` pins the media fields
					// to whatever the local record already held — it has to, since
					// those fields name files on disk that only `push_app_media`
					// writes — so the copy below never adopts this app's artwork. A
					// cloud-hosted app therefore reads back with no artwork at all, or
					// with a signature frozen on the day it was first cached. Real
					// local artwork presigns to an unsigned asset:// URL and is kept,
					// so offline apps still skip re-downloading what they already have.
					mergedData.set(app.id, [
						app,
						exists[1] ? mergeMetadataMedia(exists[1], meta) : meta,
					]);
					continue;
				}

				mergedData.set(app.id, [app, meta]);
			}

			for (const [app, meta] of localApps) {
				if (!mergedData.has(app.id)) {
					mergedData.set(app.id, [app, meta]);
				}
			}

			// The library can show the remote result while native copies are still being written.
			this.backend.backgroundTaskHandler(
				this.cacheRemoteApps(
					remoteData,
					new Set(localApps.map(([app]) => app.id)),
				),
			);
			return sortAppEntries(Array.from(mergedData.values()));
		};

		if (localApps.length === 0) {
			try {
				const remoteData = await syncRemote();
				const queryKey = [this.getApps.name || "backendFn"];
				this.backend.queryClient.setQueryData(queryKey, remoteData);
				return remoteData;
			} catch {
				return localApps;
			}
		}

		const shownApps = withShownMedia(
			localApps,
			this.backend.queryClient.getQueryData([this.getApps.name || "backendFn"]),
		);
		const promise = injectDataFunction(
			syncRemote,
			this,
			this.backend.queryClient,
			this.getApps,
			[],
			[],
			shownApps,
		);

		this.backend.backgroundTaskHandler(promise);
		return shownApps;
	}

	async getApp(appId: string): Promise<IApp> {
		let localApp: IApp | undefined;

		try {
			localApp = await invoke("get_app", {
				appId,
			});
		} catch (error) {
			console.warn("Failed to get app from local cache:", error);
		}

		if (localApp) {
			const isOffline =
				localApp.visibility === IAppVisibility.Offline ||
				(await this.backend.isOffline(appId));
			if (isOffline) {
				return localApp;
			}

			if (!this.backend.queryClient || !this.backend.profile) {
				return localApp;
			}

			const promise = injectDataFunction(
				() => this.fetchRemoteApp(appId),
				this,
				this.backend.queryClient,
				this.getApp,
				[appId],
				[],
				localApp,
			);
			this.backend.backgroundTaskHandler(promise);

			return localApp;
		}

		return this.fetchRemoteApp(appId);
	}

	async getAppAuthoritative(appId: string): Promise<IApp> {
		if (await this.backend.isLocalOnly(appId)) {
			return invoke<IApp>("get_app", { appId });
		}
		if (
			!this.backend.profile ||
			!this.backend.auth?.isAuthenticated ||
			!this.backend.auth.user?.access_token
		) {
			throw new Error("Hosted App read requires an authenticated hub session");
		}
		return expectRemoteApp(
			await fetcher<IApp>(
				this.backend.profile,
				`apps/${appId}`,
				{ method: "GET" },
				this.backend.auth,
			),
			appId,
		);
	}

	async updateApp(app: IApp): Promise<void> {
		const isOffline = await this.backend.isOffline(app.id);

		if (isOffline) {
			await invoke("update_app", {
				app: app,
			});
			return;
		}

		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.backend.queryClient
		) {
			throw new Error(
				"Profile, auth or query client not set. Cannot update app.",
			);
		}

		await fetcher(
			this.backend.profile,
			`apps/${app.id}`,
			{
				method: "PUT",
				body: JSON.stringify({
					app: app,
				}),
			},
			this.backend.auth,
		);
	}

	async updateAppAuthoritative(app: IApp): Promise<void> {
		if (await this.backend.isLocalOnly(app.id)) {
			await invoke("update_app", { app });
			return;
		}
		if (
			!this.backend.profile ||
			!this.backend.auth?.isAuthenticated ||
			!this.backend.auth.user?.access_token
		) {
			throw new Error(
				"Hosted App update requires an authenticated hub session",
			);
		}
		await fetcher(
			this.backend.profile,
			`apps/${app.id}`,
			{
				method: "PUT",
				body: JSON.stringify({ app }),
			},
			this.backend.auth,
		);
	}

	async readAppBuild(appId: string, buildId: string): Promise<unknown | null> {
		if (await this.backend.isLocalOnly(appId)) {
			return invoke<unknown | null>("read_app_build", { appId, buildId });
		}

		if (
			!this.backend.profile ||
			!this.backend.auth?.isAuthenticated ||
			!this.backend.auth.user?.access_token
		) {
			throw new Error("Profile or auth not set. Cannot read app build.");
		}
		try {
			return await fetcher<unknown>(
				this.backend.profile,
				`apps/${appId}/flowpilot-builds/${buildId}`,
				{ method: "GET" },
				this.backend.auth,
			);
		} catch (error) {
			if (isMissingResourceError(error)) return null;
			throw error;
		}
	}

	async writeAppBuild(
		appId: string,
		buildId: string,
		record: unknown,
		expectedRevision: number | null,
	): Promise<void> {
		if (await this.backend.isLocalOnly(appId)) {
			await invoke("write_app_build", {
				appId,
				buildId,
				record,
				expectedRevision,
			});
			return;
		}

		if (
			!this.backend.profile ||
			!this.backend.auth?.isAuthenticated ||
			!this.backend.auth.user?.access_token
		) {
			throw new Error("Profile or auth not set. Cannot write app build.");
		}
		await fetcher(
			this.backend.profile,
			`apps/${appId}/flowpilot-builds/${buildId}`,
			{
				method: "PUT",
				body: JSON.stringify({
					record,
					expected_revision: expectedRevision,
				}),
			},
			this.backend.auth,
		);
	}

	async getAppMeta(appId: string, language?: string): Promise<IMetadata> {
		const isOffline = await this.backend.isOffline(appId);
		let meta: IMetadata | undefined = undefined;

		try {
			meta = stabilizeMetadata(
				await invoke<IMetadata>("get_app_meta", {
					appId: appId,
					language,
				}),
			);
			if (isOffline) {
				return meta;
			}
		} catch (e) {
			console.warn("Failed to get app meta from local cache:", e);
		}

		if (!this.backend.profile || !this.backend.queryClient) {
			if (meta) {
				return meta;
			}
			return this.fetchRemoteAppMeta(appId, language);
		}

		if (meta) {
			const promise = injectDataFunction(
				() => this.fetchRemoteAppMeta(appId, language),
				this,
				this.backend.queryClient,
				this.getAppMeta,
				[appId, language],
				[],
				meta,
			);
			this.backend.backgroundTaskHandler(promise);

			return meta;
		}

		try {
			return await this.fetchRemoteAppMeta(appId, language);
		} catch (error) {
			console.error("Failed to fetch app meta from remote:", error);
			if (meta) {
				return meta;
			}
			throw new Error(
				"Failed to fetch app meta: no local cache available and remote fetch failed.",
			);
		}
	}

	async pushAppMeta(
		appId: string,
		metadata: IMetadata,
		language?: string,
	): Promise<void> {
		const isOffline = await this.backend.isOffline(appId);

		if (isOffline) {
			await invoke("push_app_meta", {
				appId: appId,
				metadata: metadata,
				language,
			});
			return;
		}

		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.backend.queryClient
		) {
			throw new Error(
				"Profile, auth or query client not set. Cannot push app meta.",
			);
		}
		await fetcher(
			this.backend.profile,
			`apps/${appId}/meta?language=${language ?? "en"}`,
			{
				method: "PUT",
				body: JSON.stringify(metadata),
			},
			this.backend.auth,
		);
		await invoke("push_app_meta", {
			appId: appId,
			metadata: metadata,
			language,
		});
	}

	/**
	 * Local apps store WebP directly. Online uploads also complete through the
	 * API, which publishes validated artwork before the UI refreshes metadata.
	 */
	async pushAppMedia(
		appId: string,
		item: IMediaItem,
		file: File,
		language?: string,
	): Promise<void> {
		const media = await encodeAppMedia(file, item);

		if (await this.backend.isOffline(appId)) {
			await this.pushLocalAppMedia(appId, item, media, language);
			return;
		}

		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.backend.queryClient
		) {
			throw new Error(
				"Profile, auth or query client not set. Cannot push app meta.",
			);
		}
		const profile = this.backend.profile;
		const auth = this.backend.auth;
		const params = new URLSearchParams({
			language: language ?? "en",
			item,
			extension: APP_MEDIA_EXTENSION,
			completion: "true",
		});
		const prepared = await fetcher<unknown>(
			this.backend.profile,
			`apps/${appId}/meta/media?${params}`,
			{ method: "PUT" },
			this.backend.auth,
		);
		await uploadArtwork(prepared, media, (uploadId) =>
			fetcher(
				profile,
				`apps/${appId}/meta/media/${uploadId}/complete?${params}`,
				{ method: "POST" },
				auth,
			),
		);
	}

	private async pushLocalAppMedia(
		appId: string,
		item: IMediaItem,
		media: File,
		language?: string,
	): Promise<void> {
		const uploadUrl = await invoke<string>("push_app_media", {
			appId,
			query: {
				language: language ?? "en",
				item,
				extension: APP_MEDIA_EXTENSION,
			},
		});

		const path = localAssetPath(uploadUrl);
		if (!path) {
			await this.backend.uploadSignedUrl(uploadUrl, media, 0, 1, () => {});
			return;
		}

		await mkdir(await dirname(path), { recursive: true });
		await writeFile(path, new Uint8Array(await media.arrayBuffer()));
	}

	async changeAppVisibility(
		appId: string,
		visibility: IAppVisibility,
	): Promise<void> {
		if (this.backend.profile && this.backend.auth && this.backend.queryClient) {
			await fetcher<IApp>(
				this.backend.profile,
				`apps/${appId}/visibility`,
				{
					method: "PATCH",
					body: JSON.stringify({
						visibility: visibility,
					}),
				},
				this.backend.auth,
			);
		}
	}

	async recordLocalAppVisibility(
		appId: string,
		visibility: IAppVisibility,
	): Promise<void> {
		await appsDB.visibility.put({ visibility, appId });
	}

	/**
	 * Unlike the fork settings, this must work offline: an app-wide stylesheet
	 * on a local-only app is exactly the case the manifest storage was chosen
	 * for, so the offline branch invokes rather than throwing.
	 */
	async getAppStylesheet(appId: string): Promise<string | undefined> {
		if (await this.backend.isOffline(appId)) {
			const css = await invoke<string | null>("app_get_stylesheet", {
				appId,
			});
			return css ?? undefined;
		}

		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth not set. Cannot read the stylesheet.");
		}

		const response = await fetcher<{ custom_css?: string | null }>(
			this.backend.profile,
			`apps/${appId}/settings/appearance`,
			{ method: "GET" },
			this.backend.auth,
		);
		// Callers write this sheet back; garbage must not read as "no stylesheet".
		if (!isRecord(response)) {
			throw new Error(
				`Unexpected response for app ${appId} appearance settings: not a settings record`,
			);
		}
		return typeof response.custom_css === "string"
			? response.custom_css
			: undefined;
	}

	async setAppStylesheet(appId: string, css: string): Promise<void> {
		if (await this.backend.isOffline(appId)) {
			await invoke("app_set_stylesheet", { appId, css });
			return;
		}

		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth not set. Cannot save the stylesheet.");
		}

		await fetcher(
			this.backend.profile,
			`apps/${appId}/settings/appearance`,
			{
				method: "PATCH",
				body: JSON.stringify({ custom_css: css }),
			},
			this.backend.auth,
		);
	}

	async getAppLegalLinks(appId: string): Promise<IAppLegalLinks> {
		return await this.fetchLegalLinks(appId, { method: "GET" });
	}

	async setAppLegalLinks(
		appId: string,
		links: IAppLegalLinks,
	): Promise<IAppLegalLinks> {
		return await this.fetchLegalLinks(appId, {
			method: "PATCH",
			body: JSON.stringify(links),
		});
	}

	private async fetchLegalLinks(
		appId: string,
		init: RequestInit,
	): Promise<IAppLegalLinks> {
		if (await this.backend.isOffline(appId)) {
			throw new Error(
				"Legal links are only available for online apps, since only they can be hosted.",
			);
		}
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error(
				`Profile or auth not set. Cannot reach the legal links of app ${appId}.`,
			);
		}
		return await fetcher<IAppLegalLinks>(
			this.backend.profile,
			`apps/${appId}/settings/legal`,
			init,
			this.backend.auth,
		);
	}

	async getShowcaseSettings(appId: string): Promise<IAppShowcaseSettings> {
		if (await this.backend.isOffline(appId)) {
			throw new Error(
				"Store page settings are only available for online apps.",
			);
		}
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error(
				"Profile or auth not set. Cannot read store page settings.",
			);
		}
		const response = await fetcher<unknown>(
			this.backend.profile,
			`apps/${appId}/settings/showcase`,
			{ method: "GET" },
			this.backend.auth,
		);
		return mergeShowcaseSettings(response);
	}

	async updateShowcaseSettings(
		appId: string,
		settings: IAppShowcaseSettings,
	): Promise<IAppShowcaseSettings> {
		if (await this.backend.isOffline(appId)) {
			throw new Error(
				"Store page settings are only available for online apps.",
			);
		}
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error(
				"Profile or auth not set. Cannot save store page settings.",
			);
		}
		const response = await fetcher<unknown>(
			this.backend.profile,
			`apps/${appId}/settings/showcase`,
			{ method: "PUT", body: JSON.stringify(settings) },
			this.backend.auth,
		);
		return mergeShowcaseSettings(response, settings);
	}

	async getShowcase(appId: string): Promise<IAppShowcase> {
		if (await this.backend.isOffline(appId)) {
			return emptyShowcase(appId);
		}
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error(
				"Profile or auth not set. Cannot read the store page showcase.",
			);
		}
		const response = await fetcher<unknown>(
			this.backend.profile,
			`apps/${appId}/showcase`,
			{ method: "GET" },
			this.backend.auth,
		);
		return normalizeShowcase(appId, response);
	}

	async changeAppAllowForking(appId: string, allow: boolean): Promise<void> {
		if (await this.backend.isOffline(appId)) {
			throw new Error("Forking settings are only available for online apps.");
		}

		if (this.backend.profile && this.backend.auth && this.backend.queryClient) {
			await fetcher<IApp>(
				this.backend.profile,
				`apps/${appId}/settings/forking`,
				{
					method: "PATCH",
					body: JSON.stringify({
						allow_forking: allow,
					}),
				},
				this.backend.auth,
			);
		}
	}

	async getForkSettings(appId: string): Promise<IForkSettings> {
		if (await this.backend.isOffline(appId)) {
			throw new Error("Forking settings are only available for online apps.");
		}

		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth not set. Cannot read fork settings.");
		}

		return fetcher<IForkSettings>(
			this.backend.profile,
			`apps/${appId}/settings/forking`,
			{ method: "GET" },
			this.backend.auth,
		);
	}

	/** A local app keeps the setting in its manifest; an online app's copy follows the hub. */
	async changeAppBotAccess(appId: string, refuseBots: boolean): Promise<void> {
		if (await this.backend.isOffline(appId)) {
			const app = await invoke<IApp>("get_app", { appId });
			await invoke("update_app", { app: { ...app, refuse_bots: refuseBots } });
			return;
		}
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth not set. Cannot change bot access.");
		}
		await fetcher(
			this.backend.profile,
			`apps/${appId}/settings/bots`,
			{
				method: "PATCH",
				body: JSON.stringify({ refuse_bots: refuseBots }),
			},
			this.backend.auth,
		);
		await this.fetchRemoteApp(appId);
	}

	async changeAppForkPolicy(appId: string, policy: IForkPolicy): Promise<void> {
		if (await this.backend.isOffline(appId)) {
			throw new Error("Forking settings are only available for online apps.");
		}

		if (this.backend.profile && this.backend.auth && this.backend.queryClient) {
			await fetcher<IApp>(
				this.backend.profile,
				`apps/${appId}/settings/forking`,
				{
					method: "PATCH",
					body: JSON.stringify({
						fork_policy: policy,
					}),
				},
				this.backend.auth,
			);
		}
	}

	async getForkPreview(
		appId: string,
		target: IForkPreviewTarget,
	): Promise<IForkPreviewResponse> {
		if (!this.backend.profile) {
			throw new Error("Profile not set. Cannot preview fork.");
		}
		const preview = await fetcher<IForkPreviewResponse>(
			this.backend.profile,
			`apps/${appId}/fork/preview?target=${target}`,
			{ method: "GET" },
			this.getRemoteAuth(),
		);
		if (!isRecord(preview)) {
			throw new Error(
				`Unexpected response for app ${appId} fork preview: not a preview record`,
			);
		}
		return preview;
	}

	async beginOfflineFork(
		appId: string,
		body: IBeginOfflineForkBody,
	): Promise<IBeginOfflineForkResponse> {
		if (!this.backend.profile) {
			throw new Error("Profile not set. Cannot create offline fork.");
		}
		return fetcher<IBeginOfflineForkResponse>(
			this.backend.profile,
			`apps/${appId}/fork/offline/begin`,
			{
				method: "POST",
				body: JSON.stringify(body),
			},
			this.getRemoteAuth(),
		);
	}

	async onlineFork(
		appId: string,
		body: IOnlineForkBody,
	): Promise<IOnlineForkResponse> {
		const profile = this.backend.profile;
		const auth = this.backend.auth;
		if (!profile || !auth) {
			throw new Error("not authenticated");
		}
		const response = await fetcher<IOnlineForkResponse | IForkJobView>(
			profile,
			`apps/${appId}/fork`,
			{
				method: "POST",
				body: JSON.stringify(body),
			},
			auth,
		);
		return resolveOnlineFork(response, (jobId) =>
			fetcher<IForkJobView>(
				profile,
				`apps/fork/jobs/${jobId}`,
				{ method: "GET" },
				auth,
			),
		);
	}

	async mergeUpstream(
		appId: string,
		request: IUpstreamRequest,
	): Promise<IUpstreamReview> {
		const profile = this.backend.profile;
		const auth = this.getRemoteAuth();
		if (request.selected !== undefined) {
			// A preview only reflects committed changes. Never overwrite an edit
			// still waiting for delivery, including a native FlowPilot edit.
			const [queued, jobs] = await Promise.all([
				offlineSyncDB.commands
					.where("appId")
					.equals(appId)
					.filter(commandSyncHasPendingMutation)
					.first(),
				this.backend.boardState.listBoardEditJobs?.(appId),
			]);
			if (
				queued ||
				jobs?.some(
					({ phase }) =>
						phase === "applying" ||
						phase === "applied_pending_delivery" ||
						phase === "failed",
				)
			) {
				throw new Error(
					"Finish syncing this project's board edits before applying upstream changes.",
				);
			}
		}

		if (await this.backend.isLocalOnly(appId)) {
			const app = await invoke<IApp>("get_app", { appId });
			const sourceId = app.forked_from;
			if (!sourceId || app.visibility !== IAppVisibility.Offline) {
				throw new Error("This project is not a local fork.");
			}
			if (!app.fork_id_seeds) {
				throw new Error(
					"This fork predates ID tracking. Its items cannot be matched safely.",
				);
			}
			const current = await this.backend.userState.getProfile();
			// A cloud project can have a local manifest too. Only an explicitly
			// offline project in this profile can supply the original from disk.
			const local = current.apps?.some((entry) => entry.app_id === sourceId)
				? await invoke<IApp>("get_app", { appId: sourceId }).catch(
						() => undefined,
					)
				: undefined;
			let file: ISignedFile | undefined;
			if (local?.visibility !== IAppVisibility.Offline) {
				if (!profile)
					throw new Error("Connect to the hub to check the original project.");
				file = await fetcher<ISignedFile>(
					profile,
					`apps/${encodeURIComponent(sourceId)}/fork/upstream/snapshot`,
					{
						method: "POST",
						body: JSON.stringify({
							app_id: appId,
							fork_id_seeds: app.fork_id_seeds,
						}),
					},
					auth,
				);
				if (!file?.url)
					throw new Error("The hub did not return an upstream snapshot.");
			}
			return invoke<IUpstreamReview>("merge_upstream", {
				appId,
				request,
				file,
			});
		}

		if (!profile || !auth)
			throw new Error("Sign in to check for upstream changes.");
		const review = await fetcher<IUpstreamReview>(
			profile,
			`apps/${encodeURIComponent(appId)}/fork/upstream`,
			{ method: "POST", body: JSON.stringify(request) },
			auth,
		);
		if (review?.applied && request.selected?.length) {
			this.backend.backgroundTaskHandler(
				this.refreshUpstreamCache(appId, request.selected),
			);
		}
		return review;
	}

	/** Refresh the native copies after a hosted merge. A failed refresh can
	 * retry on the next read without repeating the committed merge. */
	private async refreshUpstreamCache(appId: string, selected: string[]) {
		await this.fetchRemoteApp(appId).catch((error) =>
			console.warn("Could not refresh the merged project", error),
		);
		// New pages need their owning boards on disk before they can be cached.
		for (const kind of ["board", "page", "widget"]) {
			for (const key of selected) {
				if (!key.startsWith(`${kind}:`)) continue;
				const id = key.slice(kind.length + 1);
				try {
					if (kind === "board") {
						await this.backend.boardState.getBoard(appId, id, undefined, true);
					} else if (kind === "page") {
						await this.backend.pageState.getPage(appId, id);
					} else {
						await this.backend.widgetState.getWidget(appId, id);
					}
				} catch (error) {
					console.warn(`Could not refresh merged ${kind} ${id}`, error);
				}
			}
		}
	}

	async requestJoinApp(appId: string, comment?: string): Promise<void> {
		const auth = this.backend.auth;

		if (!auth?.isAuthenticated) {
			await auth?.signinRedirect();
			return;
		}

		if (this.backend.profile && this.backend.queryClient) {
			await fetcher<IApp>(
				this.backend.profile,
				`apps/${appId}/team/queue`,
				{
					method: "PUT",
					body: JSON.stringify({
						comment: comment,
					}),
				},
				auth,
			);
			return;
		}

		throw new Error("Profile or auth context not available");
	}

	async purchaseApp(appId: string): Promise<IPurchaseResponse> {
		if (this.backend.profile && this.backend.auth && this.backend.queryClient) {
			return fetcher<IPurchaseResponse>(
				this.backend.profile,
				`apps/${appId}/team/purchase`,
				{
					method: "POST",
					body: JSON.stringify({}),
				},
				this.backend.auth,
			);
		}

		if (this.backend.auth) {
			await this.backend.auth.signinRedirect();
		}
		throw new Error("You must be logged in to purchase an app.");
	}

	async getAppComments(
		appId: string,
		offset?: number,
		limit?: number,
	): Promise<AppCommentsResponse> {
		const isOffline = await this.backend.isOffline(appId);
		if (isOffline || !this.backend.profile) {
			return { comments: [], total: 0, offset: 0, limit: 20 };
		}

		const params = new URLSearchParams();
		if (offset != null) params.set("offset", String(offset));
		if (limit != null) params.set("limit", String(limit));
		const qs = params.toString();

		const response = await fetcher<{
			comments: Array<{
				id: string;
				text: string;
				rating: number;
				userId?: string;
				user_id?: string;
				userName?: string | null;
				user_name?: string | null;
				userAvatar?: string | null;
				user_avatar?: string | null;
				createdAt?: string;
				created_at?: string;
				updatedAt?: string;
				updated_at?: string;
			}>;
			total: number;
			offset: number;
			limit: number;
		}>(
			this.backend.profile,
			`apps/${appId}/comments${qs ? `?${qs}` : ""}`,
			undefined,
			this.backend.auth,
		);

		return this.normalizeAppCommentsResponse(response);
	}

	async upsertAppComment(
		appId: string,
		body: UpsertAppCommentRequest,
	): Promise<UpsertAppCommentResponse> {
		const isOffline = await this.backend.isOffline(appId);
		if (isOffline || !this.backend.profile || !this.backend.auth) {
			throw new Error("Reviews are only available for online apps.");
		}

		const response = await fetcher<{ commentId?: string; comment_id?: string }>(
			this.backend.profile,
			`apps/${appId}/comments`,
			{
				method: "PUT",
				body: JSON.stringify(body),
			},
			this.backend.auth,
		);

		return {
			commentId: response?.commentId ?? response?.comment_id ?? "",
		};
	}

	async deleteAppComment(appId: string, commentId: string): Promise<void> {
		const isOffline = await this.backend.isOffline(appId);
		if (isOffline || !this.backend.profile || !this.backend.auth) {
			throw new Error("Reviews are only available for online apps.");
		}

		await fetcher(
			this.backend.profile,
			`apps/${appId}/comments/${commentId}`,
			{
				method: "DELETE",
			},
			this.backend.auth,
		);
	}

	/**
	 * The local pins, which the native catalog and widget provider read. For an
	 * online app they first take what the hub pins, so both sides list the same.
	 * None when the hub refuses to list them to this session: the device-wide
	 * local pins were then mirrored under another role or account, and the hub
	 * still names the pin of a package to every member (`RegistryState.hubPin`).
	 */
	async recordAppActivity(appId: string): Promise<void> {
		if (
			!this.backend.profile ||
			!this.backend.auth?.isAuthenticated ||
			(await this.backend.isLocalOnly(appId))
		)
			return;
		await fetcher(
			this.backend.profile,
			`apps/${appId}/activity`,
			{ method: "POST" },
			this.backend.auth,
		);
	}

	async listPackages(appId: string): Promise<Record<string, string>> {
		const { refused } = await this.syncRemotePins(appId);
		if (refused) return {};
		return invoke("app_list_packages", { appId });
	}

	/**
	 * At most one hub sync per app every `REMOTE_PINS_SYNC_MS`, a refused one
	 * included. It is cached under the app's packages, so invalidating them, as
	 * the Packages page does after every pin change, lets the next listing sync
	 * at once. The cache never pauses offline and is not persisted, so a restart
	 * syncs again.
	 */
	private async syncRemotePins(appId: string): Promise<RemotePinSync> {
		const { queryClient, profile, auth } = this.backend;
		if (!profile || !auth?.isAuthenticated) {
			return { packages: [], refused: false };
		}
		const sync = () => syncRemotePinListing(this.backend, appId);
		if (!queryClient) return sync();
		return queryClient.fetchQuery({
			queryKey: ["app", appId, "packages", "local-pins"],
			queryFn: sync,
			staleTime: REMOTE_PINS_SYNC_MS,
			networkMode: "always",
			meta: { persist: false },
		});
	}

	async addPackage(
		appId: string,
		packageId: string,
		version: string,
	): Promise<void> {
		return invoke("app_add_package", { appId, packageId, version });
	}

	async removePackage(appId: string, packageId: string): Promise<void> {
		return invoke("app_remove_package", { appId, packageId });
	}
}
