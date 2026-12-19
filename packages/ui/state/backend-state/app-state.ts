import type {
	ExploreQuery,
	ExploreSearchQuery,
	ExploreSearchResponse,
	ResolvedExplore,
} from "../../components/store/explore/explore-types";
import type {
	IApp,
	IAppCategory,
	IAppVisibility,
	IBoard,
	IMetadata,
} from "../../lib";
import type { IAppLegalLinks } from "../../lib/legal-links";
import type { IAppSearchSort } from "../../lib/schema/app/app-search-query";
import type {
	IBeginOfflineForkBody,
	IBeginOfflineForkResponse,
	IForkPolicy,
	IForkPreviewResponse,
	IForkPreviewTarget,
	IForkSettings,
	IOnlineForkBody,
	IOnlineForkResponse,
	IUpstreamRequest,
	IUpstreamReview,
} from "../../lib/schema/app/fork";
import type {
	IAppShowcase,
	IAppShowcaseSettings,
} from "../../lib/schema/app/showcase";
import type { IGroup } from "./types";

export type IMediaItem = "icon" | "thumbnail" | "preview";

export interface IPurchaseResponse {
	checkoutUrl: string | null;
	alreadyMember: boolean;
	appId: string;
}

export interface AppCommentItem {
	id: string;
	text: string;
	rating: number;
	userId: string;
	userName?: string;
	userAvatar?: string;
	createdAt: string;
	updatedAt: string;
}

export interface AppCommentsResponse {
	comments: AppCommentItem[];
	total: number;
	offset: number;
	limit: number;
}

export interface UpsertAppCommentRequest {
	text: string;
	rating: number;
}

export interface UpsertAppCommentResponse {
	commentId: string;
}

export interface IAppState {
	createApp(
		metadata: IMetadata,
		bits: string[],
		online: boolean,
		template?: IBoard,
	): Promise<IApp>;
	deleteApp(appId: string): Promise<void>;
	/**
	 * Give up membership of an app someone else owns. The app itself survives —
	 * only this user's access to it ends — and the local copy goes with it, so
	 * nothing is left behind syncing against a project the hub will now refuse.
	 *
	 * An owner cannot leave: the hub refuses to remove a membership whose role
	 * carries the `Owner` bit. Check `roleState.getOwnRole` before offering it.
	 */
	leaveApp(appId: string): Promise<void>;
	searchApps(
		id?: string,
		query?: string,
		language?: string,
		category?: IAppCategory,
		author?: string,
		sort?: IAppSearchSort,
		tag?: string,
		offset?: number,
		limit?: number,
	): Promise<[IApp, IMetadata | undefined][]>;
	/**
	 * The curated Explore storefront resolved for this viewer (GET /store/explore). The implementation adds
	 * its own `platform`. Throws `ExploreUnsupportedError` when the hub has no Explore endpoints.
	 */
	getExplore(query: ExploreQuery): Promise<ResolvedExplore>;
	/**
	 * Mixed app/package search with facets (GET /store/explore/search). `categories` and `permissions`
	 * go out as one comma-joined param each. Throws `ExploreUnsupportedError` like {@link getExplore}.
	 */
	searchExplore(query: ExploreSearchQuery): Promise<ExploreSearchResponse>;
	getStoreGroups(offset?: number, limit?: number): Promise<IGroup[]>;
	getStoreGroup(groupId: string): Promise<IGroup>;
	/** Suites across all apps the caller is a member of (for the library). */
	getMyGroups(): Promise<IGroup[]>;
	getApps(): Promise<[IApp, IMetadata | undefined][]>;
	getApp(appId: string): Promise<IApp>;
	/** Bypass display caches when a lifecycle transition depends on the current app status. */
	getAppAuthoritative(appId: string): Promise<IApp>;
	updateApp(app: IApp): Promise<void>;
	/**
	 * Persist a lifecycle transition to the app's authoritative store. The host must use an
	 * explicit local-only classification or authenticated remote authority, with no fallback.
	 */
	updateAppAuthoritative(app: IApp): Promise<void>;
	/** Read a durable FlowPilot app-build checkpoint, or `null` when it does not exist. */
	readAppBuild(appId: string, buildId: string): Promise<unknown | null>;
	/**
	 * Create with `expectedRevision: null`, or replace the exact expected revision.
	 * The record owns its revision and an update must advance it by one.
	 */
	writeAppBuild(
		appId: string,
		buildId: string,
		record: unknown,
		expectedRevision: number | null,
	): Promise<void>;
	getAppMeta(appId: string, language?: string): Promise<IMetadata>;
	pushAppMeta(
		appId: string,
		metadata: IMetadata,
		language?: string,
	): Promise<void>;
	pushAppMedia(
		appId: string,
		item: IMediaItem,
		file: File,
		language?: string,
	): Promise<void>;
	changeAppVisibility(appId: string, visibility: IAppVisibility): Promise<void>;
	/**
	 * Read the app-wide stylesheet for editing. Owner-only on the backend
	 * (GET /apps/{app_id}/settings/appearance). The runtime never calls this —
	 * a page gets the sheet from its bootstrap, which an ordinary viewer can
	 * reach. Returns `undefined` when the app has no stylesheet.
	 */
	getAppStylesheet(appId: string): Promise<string | undefined>;
	/**
	 * Replace the app-wide stylesheet. Send the complete sheet; an empty string
	 * clears it. Owner-only on the backend
	 * (PATCH /apps/{app_id}/settings/appearance).
	 */
	setAppStylesheet(appId: string, css: string): Promise<void>;
	/**
	 * Read the legal notice and privacy policy links shown on the app's hosted
	 * pages (GET /apps/{app_id}/settings/legal). Online apps only.
	 */
	getAppLegalLinks(appId: string): Promise<IAppLegalLinks>;
	/**
	 * Update the hosted pages' legal links. An empty string clears a link, an
	 * omitted field stays unchanged. Returns the stored links
	 * (PATCH /apps/{app_id}/settings/legal).
	 */
	setAppLegalLinks(
		appId: string,
		links: IAppLegalLinks,
	): Promise<IAppLegalLinks>;
	/**
	 * Toggle the project-level Fork-an-app opt-in. Owner-only on the backend
	 * (PATCH /apps/{app_id}/settings/forking).
	 */
	changeAppAllowForking(appId: string, allow: boolean): Promise<void>;
	/**
	 * Read the opt-in plus the owner-defined policy. Owner-only on the backend
	 * (GET /apps/{app_id}/settings/forking).
	 */
	getForkSettings(appId: string): Promise<IForkSettings>;
	/**
	 * Replace the owner-defined policy describing what a fork of this app
	 * copies. Owner-only on the backend
	 * (PATCH /apps/{app_id}/settings/forking).
	 */
	changeAppForkPolicy(appId: string, policy: IForkPolicy): Promise<void>;
	/**
	 * Decide whether bots may use the app; the current value is `IApp.refuse_bots`.
	 * Owner-only on the backend (PATCH /apps/{app_id}/settings/bots); a local app
	 * stores it in its manifest.
	 */
	changeAppBotAccess(appId: string, refuseBots: boolean): Promise<void>;
	/** Owner-only (GET /apps/{app_id}/settings/showcase). Everything off when never set. */
	getShowcaseSettings(appId: string): Promise<IAppShowcaseSettings>;
	/** Owner-only (PUT /apps/{app_id}/settings/showcase). Returns the stored settings. */
	updateShowcaseSettings(
		appId: string,
		settings: IAppShowcaseSettings,
	): Promise<IAppShowcaseSettings>;
	/** What the store page shows (GET /apps/{app_id}/showcase), filtered by the server. */
	getShowcase(appId: string): Promise<IAppShowcase>;
	/** An empty request previews changes. Applying requires the reviewed revision and selection. */
	mergeUpstream(
		appId: string,
		request: IUpstreamRequest,
	): Promise<IUpstreamReview>;
	/**
	 * Pre-fork dry run — returns size totals, remote-token requirements, and
	 * the permission verdict. Safe to call as a probe before committing to a
	 * full fork. (GET /apps/{app_id}/fork/preview)
	 */
	getForkPreview(
		appId: string,
		target: IForkPreviewTarget,
	): Promise<IForkPreviewResponse>;
	/**
	 * Materialize an offline-bundle fork on the server and return scoped
	 * read credentials + the bundle prefix so the desktop client can
	 * pull the bundle. (POST /apps/{app_id}/fork/offline/begin)
	 */
	beginOfflineFork(
		appId: string,
		body: IBeginOfflineForkBody,
	): Promise<IBeginOfflineForkResponse>;
	/**
	 * Create an online → online fork on the calling user's account.
	 * (POST /apps/{app_id}/fork)
	 */
	onlineFork(
		appId: string,
		body: IOnlineForkBody,
	): Promise<IOnlineForkResponse>;
	requestJoinApp(appId: string, comment?: string): Promise<void>;
	purchaseApp(appId: string): Promise<IPurchaseResponse>;
	getAppComments(
		appId: string,
		offset?: number,
		limit?: number,
	): Promise<AppCommentsResponse>;
	upsertAppComment(
		appId: string,
		body: UpsertAppCommentRequest,
	): Promise<UpsertAppCommentResponse>;
	deleteAppComment(appId: string, commentId: string): Promise<void>;
	/**
	 * Record what an app's visibility already is, for backends that keep a
	 * local visibility cache. Purely local bookkeeping — unlike
	 * {@link changeAppVisibility} it never asks the server to change anything.
	 *
	 * Callers that make an app appear on this device without opening it (fork,
	 * acquire) must call this. A device that has not learned an app's
	 * visibility falls back to guessing, and the desktop's guess is
	 * "offline" — which routes every board and data read at the local store
	 * and away from the hub the app actually lives on.
	 */
	recordLocalAppVisibility?(
		appId: string,
		visibility: IAppVisibility,
	): Promise<void>;
	/** Tells the hub a person opened the app, so its schedules are not paused as dormant. */
	recordAppActivity?(appId: string): Promise<void>;
	listPackages?(appId: string): Promise<Record<string, string>>;
	addPackage?(appId: string, packageId: string, version: string): Promise<void>;
	removePackage?(appId: string, packageId: string): Promise<void>;
}
