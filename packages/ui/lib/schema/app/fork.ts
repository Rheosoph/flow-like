/**
 * Frontend types mirroring the API's `forking` group. These intentionally
 * stay loose (no exhaustive enum exhaustion) so future server additions
 * surface as `string` rather than `never` and don't crash clients on
 * unknown variants.
 */

import type { IAppCategory, IAppExecutionMode } from "./app";

/** Where the caller wants the fork to land. */
export type IForkPreviewTarget = "online" | "offline";

/** How the project database travels with a fork. */
export type IForkDatabaseMode = "none" | "schema_only" | "with_data";

/**
 * Owner-defined description of what a fork of an app contains. The person
 * forking gets no choice — this is read-only everywhere except the source
 * app's own settings. An app that never configured one reports the
 * permissive default (everything on, `with_data`).
 */
export interface IForkPolicy {
	flows: boolean;
	files: boolean;
	databases: IForkDatabaseMode;
	/** No-op offline — an offline bundle ships no role rows at all. */
	roles: boolean;
	widgets: boolean;
	templates: boolean;
}

/** Bytes + object count for one fork category. */
export interface IForkCategorySize {
	bytes: number;
	objects: number;
}

/**
 * Per-category size of the source app. Database objects contribute bytes
 * but are deliberately left out of the object counts.
 */
export interface IForkSizeBreakdown {
	/** Copied regardless of policy: manifest, events, pages, metadata, media. */
	always: IForkCategorySize;
	flows: IForkCategorySize;
	files: IForkCategorySize;
	databases: IForkCategorySize;
	widgets: IForkCategorySize;
	templates: IForkCategorySize;
}

/** One source table's Arrow schema, for a schema-only database fork. */
export interface IForkTableSchema {
	table: string;
	/** serde-serialized `arrow_schema::Schema`. */
	schema: unknown;
}

/** Project-level fork settings (GET /apps/{app_id}/settings/forking). */
export interface IForkSettings {
	allow_forking: boolean;
	fork_policy: IForkPolicy;
}

/** A single replaceable / re-auth-required token site on the source. */
export type IRemoteTokenSite =
	| { HttpAuthToken: { event_id: string } }
	| { OAuth: { event_id: string; sink_id: string } };

export interface IForkPreviewResponse {
	source_app_id: string;
	total_size_bytes: number;
	total_object_count: number;
	max_size_bytes: number;
	max_file_count: number;
	/** Whether the fork fits both caps *after* the owner's policy is applied. */
	within_limits: boolean;
	/**
	 * The source owner's policy. Display-only for the forker. Absent when the
	 * caller can neither fork the app nor see it, and on hubs that predate it.
	 */
	fork_policy?: IForkPolicy;
	/** Absent under the same conditions as `fork_policy`. */
	size_breakdown?: IForkSizeBreakdown;
	/** Bytes actually copied once the policy is applied. */
	selected_size_bytes: number;
	/** Objects actually copied once the policy is applied. */
	selected_object_count: number;
	requires_token: boolean;
	remote_token_sites: IRemoteTokenSite[];
	allow_forking: boolean;
	user_can_fork: boolean;
	disallow_reason: string;
	/** Packages the fork drops: the caller doesn't hold them, or no version of them can be downloaded. Empty when the fork can't happen; absent on hubs that predate it. */
	blocked_packages?: IBlockedPackage[];
	/** Packages the fork pins at another version than the source. Same conditions. */
	repinned_packages?: IRepinnedPackage[];
}

/** A package the fork carries at another version, because the pinned one isn't published. */
export interface IRepinnedPackage {
	package_id: string;
	name: string;
	/** The version the source app pins. */
	pinned_version: string;
	/** The newest published version, which the fork pins. */
	version: string;
}

export type IPackageBlock =
	| "paid"
	| "request_access"
	| "private"
	| "missing"
	| "unavailable"
	| "revoked";

export interface IBlockedPackage {
	package_id: string;
	/** Registry display name; the id when the package is private or missing. */
	name: string;
	block: IPackageBlock;
	/** Price in cents. Zero unless `block` is `paid`. */
	price: number;
	/** The caller already asked the author for access. */
	request_pending: boolean;
}

/** One file of a fork transfer and the single signed request that moves it. */
export interface ISignedFile {
	/** Path relative to the app root. */
	path: string;
	url: string;
	/** Headers the request has to carry (Azure uploads need `x-ms-blob-type`). */
	headers?: Record<string, string>;
	size?: number | null;
}

/** One page of an offline fork's content files. */
export interface IOfflineForkFilesPage {
	files: ISignedFile[];
	/** Files on this page the owner's fork policy keeps out. */
	skipped: number;
	/** Pass as `after` for the next page; absent on the last one. */
	next?: string | null;
	expires_at: string;
}

export interface IUploadUrlsResponse {
	files: ISignedFile[];
	expires_at: string;
}

export interface IAdoptUploadResponse {
	adopted: number;
	remaining: boolean;
}

/**
 * Source → destination id translation produced by a fork.
 *
 * `boards` is the one an agent orchestrating a multi-part build needs: a plan's
 * part targets name boards in the SOURCE app, and a fork allocates fresh ids, so
 * every target must be retargeted through this map before it is dispatched.
 * The node/pin maps run to thousands of entries and are of no use to a caller
 * working at board granularity.
 */
export interface IForkIdMap {
	source_app_id?: string;
	app_id?: string;
	boards?: Record<string, string>;
	events?: Record<string, string>;
	pages?: Record<string, string>;
	widgets?: Record<string, string>;
	templates?: Record<string, string>;
	[key: string]: unknown;
}

export interface IForkReport {
	id_map: IForkIdMap;
	skipped: { kind: string; source_id: string; reason: string }[];
	warnings: string[];
	bytes_copied: number;
	objects_copied: number;
}

export interface IBeginOfflineForkResponse {
	new_app_id: string;
	fork_session_id: string;
	/** The app being forked; its content files come page by page from
	 * `GET apps/{source_app_id}/fork/offline/files?seed={new_app_id}`. */
	source_app_id: string;
	/**
	 * Signed downloads of the re-keyed, secret-stripped artifacts
	 * (manifest, boards, events, widgets, templates, pages, DB-backed
	 * metadata files and app metadata media), each written under
	 * `apps/{new_app_id}/{path}`.
	 */
	meta_files: ISignedFile[];
	/** When the signed downloads stop working. */
	expires_at: string;
	remote_token_sites: IRemoteTokenSite[];
	report: IForkReport;
	/** Files in the source content prefix flagged as suspicious — only
	 * populated when the deployment has a meta/content store-split
	 * misconfiguration. Show as a warning. */
	content_store_leaks?: string[];
	/** The source owner's policy — display only; the hub already applied it. */
	fork_policy: IForkPolicy;
	/** Tables to create empty locally for a schema-only database fork. */
	db_table_schemas: IForkTableSchema[];
}

export interface IOnlineForkResponse {
	new_app_id: string;
	report: IForkReport;
}

/** An empty request previews. Applying requires the revision the user reviewed. */
export interface IUpstreamRequest {
	revision?: string;
	selected?: string[];
}

export interface IUpstreamItem {
	key: string;
	kind: "board" | "page" | "widget";
	name: string;
	status: "add" | "update" | "conflict" | "untracked" | "removed";
	details: string[];
}

export interface IUpstreamReview {
	source_app_id: string;
	revision: string;
	has_base: boolean;
	items: IUpstreamItem[];
	applied?: number;
}

export interface IForkBundleSummary {
	total_size_bytes: number;
	total_object_count: number;
}

/** Every id of a local app, so the server can mint the uploaded app's ids itself. */
export interface IUploadIdInventory {
	app_id: string;
	boards: string[];
	nodes: string[];
	pins: string[];
	layers: string[];
	events: string[];
	pages: string[];
	widgets: string[];
	templates: string[];
}

export interface IBeginOnlineForkBody {
	source_app_id?: string | null;
	id_inventory?: IUploadIdInventory;
	/** The local app's own lineage seeds: empty when it is no fork, null when unknown. */
	fork_id_seeds?: string[] | null;
	summary: IForkBundleSummary;
	language?: string;
}

export interface IBeginOnlineForkResponse {
	project_limit_exempt?: boolean;
	project_limit_notice?: string | null;
	new_app_id: string;
	fork_session_id: string;
}

export interface IFinalizeOnlineForkBody {
	visibility?: "private" | "prototype";
	app_settings?: IFinalizeOnlineForkAppSettings;
}

export interface IFinalizeOnlineForkAppSettings {
	changelog?: null | string;
	primary_category?: IAppCategory | null;
	secondary_category?: IAppCategory | null;
	price?: null | number;
	version?: null | string;
	execution_mode: IAppExecutionMode;
}

export interface IFinalizeOnlineForkResponse {
	app_id: string;
	total_size_bytes: number;
	total_object_count: number;
	visibility: string;
	status: string;
}

export interface IOnlineForkBody {
	remote_event_token?: string;
	language?: string;
}

export interface IBeginOfflineForkBody {
	remote_event_token?: string;
	language?: string;
}

/** Whether a single token supplied at fork time replaces this site's
 * credential (an HTTP auth token); an OAuth site needs a fresh re-auth.
 * Mirrors `RemoteTokenSite::is_token_replaceable()` on the server. */
export function isTokenReplaceable(site: IRemoteTokenSite): boolean {
	return "HttpAuthToken" in site;
}

/** Convenience extractor for the event id any RemoteTokenSite refers to,
 * regardless of which variant it is. Older hubs also report variants this
 * client no longer models, such as `Pat`. */
export function siteEventId(site: IRemoteTokenSite): string {
	if ("HttpAuthToken" in site) return site.HttpAuthToken.event_id;
	if ("OAuth" in site) return site.OAuth.event_id;
	const [variant] = Object.values(
		site as Record<string, { event_id?: string }>,
	);
	return variant?.event_id ?? "";
}
