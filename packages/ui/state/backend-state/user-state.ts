import type {
	QuotaOperationDetail,
	QuotaOperationsPage,
	QuotaOverview,
} from "../../lib/quota";
export type {
	QuotaOverview,
	QuotaOperationsPage,
	QuotaOperationDetail,
} from "../../lib/quota";
import type {
	IHomeDefault,
	IHomeDefaults,
	IHomeLayout,
} from "../../components/home/types";
import type { IProfile, IProfileApp, IProfileShortcut } from "../../lib";
import type {
	AvailabilityUpdate,
	CalendarLinkRequest,
	UserAvailability,
} from "../../lib/availability";
import { looksLikeAccountId } from "../../lib/user-display";
import type { ISettingsProfile } from "../../types";
import type {
	INotification,
	INotificationsOverview,
	IProjectContactsPage,
	IUserLookup,
	NotificationType,
} from "./types";

export interface IUserUpdate {
	name?: string;
	/** The username other people find and mention the account by. */
	preferred_username?: string;
	description?: string;
	avatar_extension?: string;
	accepted_terms_version?: string;
	tutorial_completed?: boolean;
	dev_mode?: boolean;
	/** Show the account's email address to other people. */
	share_email?: boolean;
}

/**
 * Sub reported by executions without an authenticated caller (local/offline
 * runs, anonymous invocations). It never identifies a stored account, so the
 * frontend resolves it to whoever is currently signed in.
 */
export const LOCAL_USER_SUB = "local";

/** The hub caps a batch lookup at 100 ids and silently drops the rest. */
export const USER_LOOKUP_BATCH_LIMIT = 100;

/** Subset of the OIDC id-token claims used to describe the signed-in user. */
export interface IUserClaims {
	sub?: string;
	name?: string;
	preferred_username?: string;
	nickname?: string;
	email?: string;
	picture?: string;
}

export function isLocalUserSub(userId?: string | null): boolean {
	return userId?.trim().toLowerCase() === LOCAL_USER_SUB;
}

/**
 * The account a stored value refers to, or null when it refers to nothing the
 * directory can answer for.
 *
 * A column name is what makes a column hold people, but a single row can still
 * hold something else — `created_by` is `"system"` for a scheduled job — so the
 * value is checked before a lookup is spent on it.
 *
 * The local placeholder is matched exactly rather than through `isLocalUserSub`:
 * the runtime writes it lowercase, and loosening that would turn an `owner`
 * column holding the word `Local` into the reader's own face.
 */
export function accountIdFromValue(value: unknown): string | null {
	if (typeof value !== "string") return null;
	const trimmed = value.trim();
	if (trimmed === LOCAL_USER_SUB) return trimmed;
	return looksLikeAccountId(trimmed) ? trimmed : null;
}

/**
 * First candidate that identifies a stored account. The local placeholder never
 * does, so it is dropped before an id is rendered or linked to a profile page.
 */
export function resolveAccountId(
	...candidates: (string | null | undefined)[]
): string | undefined {
	const match = candidates.find(
		(candidate) => candidate && !isLocalUserSub(candidate),
	);
	return match ?? undefined;
}

/**
 * Splits the ids a batch lookup was handed into the ones the directory can
 * answer and the local placeholder, which resolves to whoever is signed in and
 * so is never sent to the hub.
 */
export function partitionLookupIds(userIds: string[]): {
	subs: string[];
	local: boolean;
} {
	const subs = new Set<string>();
	let local = false;

	for (const userId of userIds) {
		const trimmed = userId?.trim();
		if (!trimmed) continue;
		if (isLocalUserSub(trimmed)) {
			local = true;
			continue;
		}
		subs.add(trimmed);
	}

	return { subs: [...subs], local };
}

/** Slices ids into requests the hub will answer in full rather than truncate. */
export function chunkLookupIds(
	subs: string[],
	size = USER_LOOKUP_BATCH_LIMIT,
): string[][] {
	const chunks: string[][] = [];
	for (let index = 0; index < subs.length; index += size) {
		chunks.push(subs.slice(index, index + size));
	}
	return chunks;
}

/**
 * Build a lookup record for the signed-in user from cached auth claims. Used
 * when the local sub cannot be resolved against the hub (offline, no account).
 */
export function userLookupFromClaims(claims?: IUserClaims | null): IUserLookup {
	return {
		id: claims?.sub ?? LOCAL_USER_SUB,
		name: claims?.name ?? (claims?.sub ? undefined : "You"),
		preferred_username: claims?.preferred_username,
		username: claims?.nickname,
		email: claims?.email,
		avatar_url: claims?.picture,
		created_at: "",
	};
}

export interface IUserInfo {
	id: string;
	stripeId?: string;
	email?: string;
	username?: string;
	preferred_username?: string;
	name?: string;
	description?: string;
	avatar?: string;

	permission?: number;
	accepted_terms_version?: string;
	tutorial_completed?: boolean;
	dev_mode?: boolean;
	/** Other people see `email`. Unset means off: it is hidden until turned on. */
	share_email?: boolean | null;

	status?: string;
	tier?: string;

	total_size?: number;

	created_at?: string;
	updated_at?: string;
}

export interface IPriceInfo {
	id?: string;
	amount: number;
	currency: string;
	interval?: string;
}

export interface ITierInfo {
	name: string;
	display_name?: string;
	tagline?: string;
	features?: string[];
	highlight?: boolean;
	badge?: string;
	product_id?: string;
	max_non_visible_projects: number;
	max_remote_executions: number;
	max_runtime_ms?: number;
	max_concurrent_executions?: number;
	max_ai_cost_micros?: number;
	min_cron_interval_secs?: number;
	execution_tier: string;
	max_total_size: number;
	max_llm_cost: number;
	max_llm_calls?: number;
	llm_tiers: string[];
	price?: IPriceInfo;
	prices?: IPriceInfo[];
	contact_url?: string;
}

export interface IConversionInfo {
	enabled: boolean;
	mode: "consumer" | "enterprise" | string;
	headline?: string;
	subheadline?: string;
	contact_name: string;
	contact_email: string;
	contact_url: string;
	contact_message?: string;
}

export interface IPricingResponse {
	current_tier: string;
	tiers: Record<string, ITierInfo>;
	conversion?: IConversionInfo;
}

export interface ISubscribeRequest {
	tier: string;
	price_id?: string;
	interval?: "month" | "year";
	success_url: string;
	cancel_url: string;
}

export interface ISubscribeResponse {
	checkout_url: string;
	session_id: string;
}

export interface IBillingSession {
	session_id: string;
	url: string;
}

export interface IAccountDeletionStatus {
	scheduled: boolean;
	scheduled_for: string | null;
	requested_at: string | null;
	restorable: boolean;
}

export type PushTargetPlatform = "IOS" | "ANDROID" | "DESKTOP";

export interface IRegisterPushTargetRequest {
	device_id: string;
	platform: PushTargetPlatform;
	token: string;
	device_name?: string;
	channel_id?: string | null;
	metadata?: Record<string, unknown>;
}

export interface IRegisterPushTargetResponse {
	id: string;
	provider: string;
	success: boolean;
	push_enabled: boolean;
}

export interface IPushTargetStatus {
	/** Optional while older hubs roll out delivery diagnostics. */
	eligible?: boolean;
	stale?: boolean;
	last_delivery_status?: "accepted" | "failed" | null;
	last_delivery_at?: string | null;
	last_delivery_error?: string | null;
	device_id: string;
	provider?: string | null;
	registered: boolean;
	push_enabled: boolean;
	platform?: PushTargetPlatform | null;
	device_name?: string | null;
	channel_id?: string | null;
	failure_count?: number | null;
	last_registered_at?: string | null;
	last_seen_at?: string | null;
	invalidated_at?: string | null;
	invalidation_reason?: string | null;
	updated_at?: string | null;
}

/** Widget info returned from the user widgets endpoint */
export interface IUserWidgetInfo {
	/** The app ID where the widget is defined */
	appId: string;
	/** The widget ID */
	widgetId: string;
	/** Widget metadata */
	metadata: {
		name: string;
		description: string;
		thumbnail?: string | null;
		tags: string[];
		icon?: string | null;
		preview_media?: string[];
	};
}

/** Template info returned from the user templates endpoint */
export interface IUserTemplateInfo {
	/** The app ID where the template is defined */
	appId: string;
	/** The template ID */
	templateId: string;
	/** Template metadata */
	metadata: {
		name: string;
		description: string;
		thumbnail?: string | null;
		tags: string[];
		icon?: string | null;
		preview_media?: string[];
	};
}

export interface IUserState {
	getAvailability?(): Promise<UserAvailability>;
	updateAvailability?(value: AvailabilityUpdate): Promise<UserAvailability>;
	clearAvailability?(): Promise<UserAvailability>;
	linkCalendar?(value: CalendarLinkRequest): Promise<UserAvailability>;
	unlinkCalendar?(id: string): Promise<UserAvailability>;
	refreshCalendars?(): Promise<UserAvailability>;
	getHomeDefaults(defaultId?: string): Promise<IHomeDefaults>;
	saveHomeLayout(
		layout: IHomeLayout | null,
		profileId?: string,
	): Promise<IProfile>;
	saveHomeDefault(
		id: string,
		layout: IHomeLayout | null,
		expectedRevision?: string | null,
	): Promise<IHomeDefault | null>;
	lookupUser(userId: string): Promise<IUserLookup>;
	/**
	 * Resolves many accounts in one call. Ids that match nothing are absent from
	 * the result rather than reported, so callers key the response by `id` — with
	 * one exception: the local placeholder comes back under the signed-in
	 * account's own id, because that is who it names.
	 */
	lookupUsers(userIds: string[]): Promise<IUserLookup[]>;
	searchUsers(query: string, appId?: string): Promise<IUserLookup[]>;
	getProjectContacts(
		appId: string,
		after?: string,
	): Promise<IProjectContactsPage>;
	getNotifications(): Promise<INotificationsOverview>;
	/**
	 * `notificationType` is applied by the source, not over the returned page, so
	 * asking for one kind cannot come back empty just because the newest rows are
	 * all of the other kind. Omit it for every kind.
	 *
	 * It sits before the pagination pair because `useInfiniteInvoke` appends
	 * `offset` and `limit` as the last two arguments; a parameter after them
	 * would be handed a page number.
	 */
	listNotifications(
		unreadOnly?: boolean,
		notificationType?: NotificationType,
		offset?: number,
		limit?: number,
	): Promise<INotification[]>;
	markNotificationRead(notificationId: string): Promise<void>;
	deleteNotification(notificationId: string): Promise<void>;
	markAllNotificationsRead(): Promise<number>;
	registerPushTarget(
		request: IRegisterPushTargetRequest,
	): Promise<IRegisterPushTargetResponse>;
	getPushTargetStatus(deviceId: string): Promise<IPushTargetStatus>;
	setPushTargetEnabled(
		deviceId: string,
		enabled: boolean,
	): Promise<IPushTargetStatus>;
	getProfile(): Promise<IProfile>;
	getProfiles(): Promise<IProfile[]>;
	getSettingsProfile(): Promise<ISettingsProfile>;
	getAllSettingsProfiles(): Promise<ISettingsProfile[]>;
	updateUser(data: IUserUpdate, avatar?: File): Promise<void>;
	updateProfileApp(
		profile: ISettingsProfile,
		app: IProfileApp,
		operation: "Upsert" | "Remove",
	): Promise<void>;
	updateProfileShortcuts(
		profile: ISettingsProfile,
		shortcuts: IProfileShortcut[],
	): Promise<void>;
	/** Replaces the bots the profile hides; see `IProfile.hidden_bots` for what an entry names. */
	updateProfileHiddenBots(
		profile: ISettingsProfile,
		hiddenBots: string[],
	): Promise<void>;
	/** Replaces the bots the profile pins, in order; see `IProfile.pinned_bots` for what an entry names. */
	updateProfilePinnedBots(
		profile: ISettingsProfile,
		pinnedBots: string[],
	): Promise<void>;
	getInfo(): Promise<IUserInfo>;
	createPAT(
		name: string,
		validUntil?: Date,
		permissions?: number,
	): Promise<{ pat: string; permission: number }>;
	getPATs(): Promise<
		{
			id: string;
			name: string;
			created_at: string;
			valid_until: string | null;
			permission: number;
		}[]
	>;
	deletePAT(id: string): Promise<void>;
	getPricing(): Promise<IPricingResponse>;
	getQuotaUsage(includeHistory?: boolean): Promise<QuotaOverview>;
	getQuotaOperationDetail(id: string): Promise<QuotaOperationDetail>;
	getQuotaOperations(cursor?: string): Promise<QuotaOperationsPage>;
	createSubscription(request: ISubscribeRequest): Promise<ISubscribeResponse>;
	getBillingSession(): Promise<IBillingSession>;
	getAccountDeletion(): Promise<IAccountDeletionStatus>;
	requestAccountDeletion(): Promise<IAccountDeletionStatus>;
	restoreAccount(): Promise<IAccountDeletionStatus>;
	/** Get all widgets accessible to the user across all apps with ReadWidgets permission */
	getUserWidgets(language?: string): Promise<IUserWidgetInfo[]>;
	/** Get all templates accessible to the user across all apps with ReadTemplates permission */
	getUserTemplates(language?: string): Promise<IUserTemplateInfo[]>;
	/** List public starter profile templates from a hub (defaults to current hub). */
	getProfileTemplates?(hubOrigin?: string): Promise<IProfile[]>;
	/** Instantiate a hub starter profile template into a user profile. */
	instantiateProfileTemplate?(
		request: IInstantiateProfileTemplateRequest,
		hubOrigin?: string,
	): Promise<IInstantiateProfileTemplateResponse>;
	/** Create a blank profile directly on the hub when skipping starter templates. */
	createEmptyProfile?(name?: string, description?: string): Promise<IProfile>;
}

export interface IInstantiateProfileTemplateRequest {
	template_id: string;
	profile_id?: string;
	name?: string | null;
	description?: string | null;
	hub?: string | null;
}

export interface IInstantiateProfileTemplateBotSummary {
	id: string;
	template_bot_id: string;
	name: string;
}

export interface IInstantiateProfileTemplateSkippedBot {
	template_bot_id: string;
	name: string;
	reason: string;
}

export interface IInstantiateProfileTemplateResponse {
	profile: IProfile;
	joined_app_ids: string[];
	already_member_app_ids: string[];
	skipped_app_ids: string[];
	created_bots: IInstantiateProfileTemplateBotSummary[];
	skipped_bots: IInstantiateProfileTemplateSkippedBot[];
	mode?: "hub" | "local_only";
}
