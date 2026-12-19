import type {
	IMetadata,
	IProfile,
	IProfileApp,
	IProfileShortcut,
	ISettingsProfile,
	IUserState,
} from "@flow-like/flow-like-ui";
import type {
	IHomeDefault,
	IHomeDefaults,
	IHomeLayout,
} from "@flow-like/flow-like-ui/components/home/types";
import { getApiOrigin } from "@flow-like/flow-like-ui/lib/api-url";
import type {
	AvailabilityUpdate,
	CalendarLinkRequest,
	UserAvailability,
} from "@flow-like/flow-like-ui/lib/availability";
import { parseDateValue } from "@flow-like/flow-like-ui/lib/date";
import { normalizePersonalAccessTokens } from "@flow-like/flow-like-ui/lib/personal-access-token";
import {
	type MediaUploadResponse,
	updateAccountWithAvatar,
} from "@flow-like/flow-like-ui/lib/profile-media-upload";
import { asArray, isRecord } from "@flow-like/flow-like-ui/lib/response-shape";
import type {
	INotification,
	INotificationsOverview,
	IProjectContactsPage,
	IUserLookup,
	NotificationType,
} from "@flow-like/flow-like-ui/state/backend-state/types";
import {
	type IAccountDeletionStatus,
	type IBillingSession,
	type IInstantiateProfileTemplateRequest,
	type IInstantiateProfileTemplateResponse,
	type IPricingResponse,
	type IPushTargetStatus,
	type IRegisterPushTargetRequest,
	type IRegisterPushTargetResponse,
	type ISubscribeRequest,
	type ISubscribeResponse,
	type IUserInfo,
	type IUserTemplateInfo,
	type IUserUpdate,
	type IUserWidgetInfo,
	type QuotaOperationDetail,
	type QuotaOperationsPage,
	type QuotaOverview,
	chunkLookupIds,
	isLocalUserSub,
	partitionLookupIds,
	userLookupFromClaims,
} from "@flow-like/flow-like-ui/state/backend-state/user-state";
import { IConnectionMode } from "@flow-like/flow-like-ui/types";
import { createId } from "@paralleldrive/cuid2";
import { invoke } from "@tauri-apps/api/core";
import { fetch as tauriFetch } from "@tauri-apps/plugin-http";
import { fetcher } from "../../lib/api";
import { ApiResponseError } from "../../lib/api-error";
import { type IShortcut, appsDB } from "../../lib/apps-db";
import {
	type ILocalNotification,
	deleteLocalNotification,
	getLocalNotificationCounts,
	getLocalNotifications,
	markAllLocalNotificationsRead,
	markLocalNotificationRead,
} from "../../lib/notifications-db";
import { profileHubOrigin } from "../../lib/profile-hub";
import { type OnlineProfile, toLocalProfile } from "../../lib/profile-sync";
import { HUB_REFRESH_TIMEOUT_MS } from "../../lib/request-deadline";
import type { TauriBackend } from "../tauri-provider";

function localToINotification(local: ILocalNotification): INotification {
	return {
		id: local.id,
		user_id: local.userId,
		app_id: local.appId,
		title: local.title,
		description: local.description,
		icon: local.icon,
		link: local.link,
		notification_type: local.notificationType,
		read: local.read,
		source_run_id: local.sourceRunId,
		source_node_id: local.sourceNodeId,
		created_at: local.createdAt,
		read_at: local.readAt,
	};
}

function sortNotificationsByCreatedAtDesc(
	notifications: INotification[],
): INotification[] {
	// Local rows carry an explicit-UTC instant while hub rows may not, so both
	// sides go through the parser rather than through new Date().
	return notifications.sort(
		(a, b) =>
			(parseDateValue(b.created_at)?.getTime() ?? 0) -
			(parseDateValue(a.created_at)?.getTime() ?? 0),
	);
}

// The hub serializes the sea-orm model directly: JSON key `type` with values
// "Workflow"/"System". The UI contract is `notification_type` with "WORKFLOW"/
// "SYSTEM", so map it here at the boundary.
function normalizeRemoteNotification(raw: INotification): INotification {
	const rawType =
		(raw as { notification_type?: string }).notification_type ??
		(raw as { type?: string }).type;
	const notification_type =
		typeof rawType === "string" && rawType.toUpperCase() === "WORKFLOW"
			? "WORKFLOW"
			: "SYSTEM";
	return { ...raw, notification_type };
}

// A local workflow notification and its hub-persisted copy share a source run +
// node but never an id, so key duplicate detection on the pair.
function notificationRunKey(notification: INotification): string | null {
	return notification.source_run_id && notification.source_node_id
		? `${notification.source_run_id}::${notification.source_node_id}`
		: null;
}

const REMOTE_NOTIFICATION_PAGE_SIZE = 100;

function normalizeProfileShortcut(
	shortcut: IProfileShortcut,
	profileId: string,
): IShortcut {
	return {
		...shortcut,
		profileId,
		appId: shortcut.appId ?? undefined,
		icon: shortcut.icon ?? undefined,
	};
}

export class UserState implements IUserState {
	constructor(private readonly backend: TauriBackend) {}

	async getHomeDefaults(defaultId?: string): Promise<IHomeDefaults> {
		const profile = this.backend.profile;
		if (!profile) throw new Error("Profile context is not available");
		const query = defaultId
			? `?default_id=${encodeURIComponent(defaultId)}`
			: "";
		const defaults = await fetcher<IHomeDefaults>(
			profile,
			`info/home-defaults${query}`,
			{ method: "GET" },
			this.backend.auth,
		);
		// Throwing keeps the last good default cached instead of replacing it.
		if (!isRecord(defaults)) {
			throw new Error("Unexpected response from info/home-defaults");
		}
		return defaults;
	}

	async saveHomeLayout(
		layout: IHomeLayout | null,
		profileId?: string,
	): Promise<IProfile> {
		const id = profileId ?? (await this.getProfile()).id;
		if (!id) throw new Error("Profile ID is required");
		const saved = await invoke<IProfile>("profile_update_home_layout", {
			profileId: id,
			layout,
		});
		if (!saved || saved.id !== id) {
			throw new Error(
				"The desktop app could not confirm the saved Home layout. Restart or update the app, then try again. Your draft has been kept.",
			);
		}
		window.dispatchEvent(new CustomEvent("flow-like:profile-sync"));
		return saved;
	}

	async saveHomeDefault(
		id: string,
		layout: IHomeLayout | null,
		expectedRevision?: string | null,
	): Promise<IHomeDefault | null> {
		const profile = this.backend.profile;
		if (!profile) throw new Error("Profile context is not available");
		return fetcher<IHomeDefault | null>(
			profile,
			`admin/home-defaults/${encodeURIComponent(id)}`,
			{
				method: "PUT",
				body: JSON.stringify({
					layout,
					expected_revision: expectedRevision ?? null,
				}),
			},
			this.backend.auth,
		);
	}

	private hasRemoteAccessToken(): boolean {
		return Boolean(
			this.backend.profile &&
				this.backend.auth?.isAuthenticated &&
				this.backend.auth.user?.access_token,
		);
	}

	private getUserId(): string {
		return this.backend.auth?.user?.profile?.sub ?? "offline-user";
	}

	private getRelevantLocalUserIds(): string[] {
		const userId = this.getUserId();
		return userId === "offline-user" ? [userId] : [userId, "offline-user"];
	}

	private async getMergedLocalNotificationCounts(): Promise<{
		total: number;
		unread: number;
	}> {
		const counts = await Promise.all(
			this.getRelevantLocalUserIds().map((userId) =>
				getLocalNotificationCounts(userId),
			),
		);

		return counts.reduce(
			(acc, count) => ({
				total: acc.total + count.total,
				unread: acc.unread + count.unread,
			}),
			{ total: 0, unread: 0 },
		);
	}

	private async getMergedLocalNotifications(
		limit: number,
		unreadOnly: boolean,
		notificationType?: NotificationType,
	): Promise<INotification[]> {
		const localNotifications = await Promise.all(
			this.getRelevantLocalUserIds().map((userId) =>
				// The local store has no kind column to filter on, so the kind is
				// applied after mapping. `limit` is asked for before that filter, so a
				// kind-filtered local list can come back short — the remote half of
				// the merge is the one that has to be complete.
				getLocalNotifications(userId, limit, 0, unreadOnly),
			),
		);

		const merged = new Map<string, INotification>();
		for (const notification of localNotifications
			.flat()
			.map(localToINotification)) {
			if (
				notificationType &&
				notification.notification_type !== notificationType
			)
				continue;
			merged.set(notification.id, notification);
		}

		return sortNotificationsByCreatedAtDesc([...merged.values()]).slice(
			0,
			limit,
		);
	}

	private async markAllRelevantLocalNotificationsRead(): Promise<number> {
		const counts = await Promise.all(
			this.getRelevantLocalUserIds().map((userId) =>
				markAllLocalNotificationsRead(userId),
			),
		);

		return counts.reduce((sum, count) => sum + count, 0);
	}

	/**
	 * Local executions report the "local" sub, which no account matches —
	 * resolve it to the signed-in user, falling back to cached auth claims
	 * when the hub is unreachable.
	 */
	private async lookupCurrentUser(): Promise<IUserLookup> {
		const claims = this.backend.auth?.user?.profile;
		const sub = claims?.sub;

		if (sub && !isLocalUserSub(sub) && this.hasRemoteAccessToken()) {
			try {
				return await this.lookupUser(sub);
			} catch (error) {
				console.warn(
					"[UserState.lookupUser] falling back to auth claims for the local sub:",
					error,
				);
			}
		}

		return userLookupFromClaims(claims);
	}

	async lookupUser(userId: string): Promise<IUserLookup> {
		if (isLocalUserSub(userId)) {
			return await this.lookupCurrentUser();
		}

		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		const result = await fetcher<IUserLookup>(
			this.backend.profile,
			`user/lookup/${userId}`,
			{
				method: "GET",
			},
			this.backend.auth,
		);

		if (!isRecord(result)) {
			throw new Error(`Unexpected response from user/lookup for ${userId}`);
		}
		return result;
	}

	/**
	 * Runs unattended behind every table that shows a user column, so it refuses
	 * to reach the hub without a token rather than spraying 401s and silent
	 * renew attempts at a session that does not exist.
	 */
	async lookupUsers(userIds: string[]): Promise<IUserLookup[]> {
		const { subs, local } = partitionLookupIds(userIds);
		const resolved: IUserLookup[] = local
			? [await this.lookupCurrentUser()]
			: [];

		if (subs.length === 0) return resolved;

		if (!this.backend.profile || !this.hasRemoteAccessToken()) {
			throw new Error("The user directory is unavailable while signed out");
		}

		const profile = this.backend.profile;
		const auth = this.backend.auth;
		const batches = await Promise.all(
			chunkLookupIds(subs).map((chunk) =>
				fetcher<IUserLookup[]>(
					profile,
					"user/lookup",
					{
						method: "POST",
						body: JSON.stringify({ user_ids: chunk }),
					},
					auth,
				),
			),
		);

		for (const batch of batches) resolved.push(...asArray(batch));
		return resolved;
	}
	/**
	 * Throws on failure on purpose: swallowing the error here renders a broken
	 * lookup as an empty directory, which is indistinguishable from "nobody
	 * matched" and hides outages from whoever is trying to invite someone.
	 */
	async searchUsers(query: string, appId?: string): Promise<IUserLookup[]> {
		const trimmed = query.trim();
		if (!trimmed || !this.backend.profile || !this.backend.auth) {
			return [];
		}

		const result = await fetcher<IUserLookup[]>(
			this.backend.profile,
			`user/search/${encodeURIComponent(trimmed)}?${new URLSearchParams({ limit: "25", ...(appId ? { app_id: appId } : {}) })}`,
			{
				method: "GET",
			},
			this.backend.auth,
		);

		return asArray(result);
	}
	async getProjectContacts(
		appId: string,
		after?: string,
	): Promise<IProjectContactsPage> {
		if (!this.backend.profile || !this.backend.auth) {
			return { users: [], next_cursor: null };
		}
		const params = new URLSearchParams({ app_id: appId, limit: "500" });
		if (after) params.set("after", after);
		const page = await fetcher<IProjectContactsPage>(
			this.backend.profile,
			`user/contacts?${params}`,
			{ method: "GET" },
			this.backend.auth,
		);
		if (!isRecord(page)) {
			throw new Error(
				`Unexpected response from user/contacts for app ${appId}`,
			);
		}
		return {
			users: asArray(page.users),
			next_cursor:
				typeof page.next_cursor === "string" ? page.next_cursor : null,
		};
	}
	async getNotifications(): Promise<INotificationsOverview> {
		// Get local notifications first (works offline)
		let localCounts = { total: 0, unread: 0 };
		try {
			localCounts = await this.getMergedLocalNotificationCounts();
		} catch (e) {
			console.error(
				"[UserState.getNotifications] Error getting local counts:",
				e,
			);
		}

		// Try to get remote notifications if online
		if (
			this.backend.profile &&
			this.backend.auth &&
			this.hasRemoteAccessToken()
		) {
			try {
				const remoteResult = await fetcher<INotificationsOverview>(
					this.backend.profile,
					"user/notifications",
					{ method: "GET" },
					this.backend.auth,
				);

				if (isRecord(remoteResult)) {
					return {
						invites_count: remoteResult.invites_count ?? 0,
						notifications_count:
							(remoteResult.notifications_count ?? 0) + localCounts.total,
						unread_count: (remoteResult.unread_count ?? 0) + localCounts.unread,
					};
				}
			} catch {
				// Fall back to local only on API error
			}
		}

		// Offline or API error: return local counts only
		return {
			invites_count: 0,
			notifications_count: localCounts.total,
			unread_count: localCounts.unread,
		};
	}

	private async fetchRemoteNotifications(
		unreadOnly: boolean,
		count: number,
		notificationType?: NotificationType,
	): Promise<INotification[]> {
		const collected: INotification[] = [];
		let pageOffset = 0;

		// The server clamps `limit` to 100; page through it so the merged list
		// can extend past the first 100 items instead of dead-ending there.
		while (collected.length < count) {
			const params = new URLSearchParams({
				limit: Math.min(
					REMOTE_NOTIFICATION_PAGE_SIZE,
					count - collected.length,
				).toString(),
				offset: pageOffset.toString(),
				unread_only: unreadOnly.toString(),
			});
			if (notificationType) params.set("notification_type", notificationType);

			const batch = asArray(
				await fetcher<INotification[]>(
					// biome-ignore lint/style/noNonNullAssertion: callers guard presence
					this.backend.profile!,
					`user/notifications/list?${params}`,
					{ method: "GET" },
					// biome-ignore lint/style/noNonNullAssertion: callers guard presence
					this.backend.auth!,
				),
			);

			if (!batch.length) break;
			collected.push(...batch.filter(isRecord));
			if (batch.length < REMOTE_NOTIFICATION_PAGE_SIZE) break;
			pageOffset += REMOTE_NOTIFICATION_PAGE_SIZE;
		}

		return collected.map(normalizeRemoteNotification);
	}

	async listNotifications(
		unreadOnly = false,
		notificationType?: NotificationType,
		offset = 0,
		limit = 20,
	): Promise<INotification[]> {
		// Get local notifications first (works offline)
		let localNotifications: INotification[] = [];
		try {
			localNotifications = await this.getMergedLocalNotifications(
				limit + offset,
				unreadOnly,
				notificationType,
			);
		} catch (e) {
			console.error(
				"[UserState.listNotifications] Error getting local notifications:",
				e,
			);
		}

		// Try to get remote notifications if online
		let remoteResult: INotification[] = [];
		if (
			this.backend.profile &&
			this.backend.auth &&
			this.hasRemoteAccessToken()
		) {
			try {
				remoteResult = await this.fetchRemoteNotifications(
					unreadOnly,
					limit + offset,
					notificationType,
				);
			} catch (error) {
				// Offline / network failures fall back to local history silently. A
				// genuine server error with nothing local to show is surfaced so the
				// page renders an error state instead of a misleading "you're caught
				// up".
				if (
					error instanceof ApiResponseError &&
					localNotifications.length === 0
				) {
					throw error;
				}
				console.warn(
					"[UserState.listNotifications] remote fetch failed:",
					error,
				);
			}
		}

		// The hub owns persistence for signed-in runs, so a workflow notification
		// can exist both remotely and as a local shadow (different ids, same source
		// run + node). Prefer the remote copy and drop the local duplicate.
		const remoteRunKeys = new Set<string>();
		for (const notification of remoteResult) {
			const key = notificationRunKey(notification);
			if (key) remoteRunKeys.add(key);
		}

		const byId = new Map<string, INotification>();
		for (const notification of remoteResult) {
			byId.set(notification.id, notification);
		}
		for (const notification of localNotifications) {
			const key = notificationRunKey(notification);
			if (key && remoteRunKeys.has(key)) continue;
			if (!byId.has(notification.id)) byId.set(notification.id, notification);
		}

		const merged = sortNotificationsByCreatedAtDesc([...byId.values()]);

		// Apply pagination to merged result
		return merged.slice(offset, offset + limit);
	}

	async markNotificationRead(notificationId: string): Promise<void> {
		// Try local first
		try {
			if (await markLocalNotificationRead(notificationId)) {
				return;
			}
		} catch {
			// Not a local notification, try remote
		}

		// Only attempt remote if authenticated
		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			return; // Silently succeed for offline mode
		}

		await fetcher(
			this.backend.profile,
			`user/notifications/${notificationId}/read`,
			{
				method: "POST",
			},
			this.backend.auth,
		);
	}

	async deleteNotification(notificationId: string): Promise<void> {
		// Try local first
		try {
			if (await deleteLocalNotification(notificationId)) {
				return;
			}
		} catch {
			// Not a local notification, try remote
		}

		// Only attempt remote if authenticated
		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			return; // Silently succeed for offline mode
		}

		await fetcher(
			this.backend.profile,
			`user/notifications/${notificationId}`,
			{
				method: "DELETE",
			},
			this.backend.auth,
		);
	}

	async markAllNotificationsRead(): Promise<number> {
		let remoteResult = 0;

		// Try remote if authenticated
		if (
			this.backend.profile &&
			this.backend.auth &&
			this.hasRemoteAccessToken()
		) {
			try {
				const count = await fetcher<number>(
					this.backend.profile,
					"user/notifications/read-all",
					{
						method: "POST",
					},
					this.backend.auth,
				);
				remoteResult = typeof count === "number" ? count : 0;
			} catch {
				// Ignore remote errors for offline support
			}
		}

		// Also mark all local notifications as read
		let localCount = 0;
		try {
			localCount = await this.markAllRelevantLocalNotificationsRead();
		} catch {
			// Ignore local errors
		}

		return remoteResult + localCount;
	}

	async registerPushTarget(
		request: IRegisterPushTargetRequest,
	): Promise<IRegisterPushTargetResponse> {
		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			throw new Error("Profile or auth context not available");
		}

		return fetcher<IRegisterPushTargetResponse>(
			this.backend.profile,
			"user/push-targets/register",
			{
				method: "POST",
				body: JSON.stringify(request),
			},
			this.backend.auth,
		);
	}

	async getPushTargetStatus(deviceId: string): Promise<IPushTargetStatus> {
		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			throw new Error("Profile or auth context not available");
		}

		return fetcher<IPushTargetStatus>(
			this.backend.profile,
			`user/push-targets/${encodeURIComponent(deviceId)}`,
			{ method: "GET" },
			this.backend.auth,
		);
	}

	async setPushTargetEnabled(
		deviceId: string,
		enabled: boolean,
	): Promise<IPushTargetStatus> {
		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			throw new Error("Profile or auth context not available");
		}

		return fetcher<IPushTargetStatus>(
			this.backend.profile,
			`user/push-targets/${encodeURIComponent(deviceId)}`,
			{
				method: "PATCH",
				body: JSON.stringify({ push_enabled: enabled }),
			},
			this.backend.auth,
		);
	}

	async getProfile(): Promise<IProfile> {
		const profile: ISettingsProfile = await invoke("get_current_profile");
		if (profile.hub_profile === undefined) {
			throw new Error("Profile not found");
		}
		return profile.hub_profile;
	}
	async getProfiles(): Promise<IProfile[]> {
		const profiles =
			await invoke<Record<string, ISettingsProfile>>("get_profiles");
		return Object.values(profiles)
			.map((p) => p.hub_profile)
			.filter((p): p is IProfile => p !== undefined);
	}
	async getSettingsProfile(): Promise<ISettingsProfile> {
		const profile: ISettingsProfile = await invoke("get_current_profile");
		return profile;
	}
	async getAllSettingsProfiles(): Promise<ISettingsProfile[]> {
		const profiles =
			await invoke<Record<string, ISettingsProfile>>("get_profiles");
		return Object.values(profiles);
	}

	async updateUser(data: IUserUpdate, avatar?: File): Promise<void> {
		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			throw new Error("Profile or auth context not available");
		}

		const profile = this.backend.profile;
		await updateAccountWithAvatar(data, avatar, (body) =>
			fetcher<MediaUploadResponse>(
				profile,
				"user/info",
				{ method: "PUT", body: JSON.stringify(body) },
				this.backend.auth,
			),
		);
	}

	async getInfo(): Promise<IUserInfo> {
		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			throw new Error("Profile or auth context not available");
		}

		const result = await fetcher<IUserInfo>(
			this.backend.profile,
			"user/info",
			{
				method: "GET",
			},
			this.backend.auth,
		);

		if (!isRecord(result)) {
			throw new Error("Unexpected response from user/info");
		}
		return result;
	}
	private availabilityRequest(
		path: string,
		method: string,
		value?: unknown,
	): Promise<UserAvailability> {
		if (!this.backend.profile || !this.hasRemoteAccessToken())
			throw new Error("Sign in to manage availability.");
		return fetcher(
			this.backend.profile,
			path,
			{
				method,
				...(value === undefined ? {} : { body: JSON.stringify(value) }),
			},
			this.backend.auth,
		);
	}
	getAvailability(): Promise<UserAvailability> {
		return this.availabilityRequest("user/availability", "GET");
	}
	updateAvailability(value: AvailabilityUpdate): Promise<UserAvailability> {
		return this.availabilityRequest("user/availability", "PUT", value);
	}
	clearAvailability(): Promise<UserAvailability> {
		return this.availabilityRequest("user/availability", "DELETE");
	}
	linkCalendar(value: CalendarLinkRequest): Promise<UserAvailability> {
		return this.availabilityRequest(
			"user/availability/calendars",
			"POST",
			value,
		);
	}
	unlinkCalendar(id: string): Promise<UserAvailability> {
		return this.availabilityRequest(
			`user/availability/calendars/${encodeURIComponent(id)}`,
			"DELETE",
		);
	}
	refreshCalendars(): Promise<UserAvailability> {
		return this.availabilityRequest(
			"user/availability/calendars/refresh",
			"POST",
			{},
		);
	}

	async updateProfileApp(
		profile: ISettingsProfile,
		app: IProfileApp,
		operation: "Upsert" | "Remove",
	): Promise<void> {
		await invoke("profile_update_app", {
			profile,
			app,
			operation,
		});
	}

	async updateProfileShortcuts(
		profile: ISettingsProfile,
		shortcuts: IProfileShortcut[],
	): Promise<void> {
		const profileId = profile.hub_profile.id;
		if (!profileId) {
			throw new Error("Profile ID is required");
		}

		const normalizedShortcuts = shortcuts.map((shortcut) =>
			normalizeProfileShortcut(shortcut, profileId),
		);
		const nextShortcutIds = new Set(
			normalizedShortcuts.map((shortcut) => shortcut.id),
		);
		const localShortcuts = await appsDB.shortcuts
			.where("profileId")
			.equals(profileId)
			.toArray();

		await appsDB.transaction("rw", appsDB.shortcuts, async () => {
			for (const shortcut of normalizedShortcuts) {
				await appsDB.shortcuts.put(shortcut);
			}
			for (const localShortcut of localShortcuts) {
				if (!nextShortcutIds.has(localShortcut.id)) {
					await appsDB.shortcuts.delete(localShortcut.id);
				}
			}
		});

		profile.hub_profile.shortcuts = normalizedShortcuts;
		await invoke("profile_update_shortcuts", {
			profileId,
			shortcuts: normalizedShortcuts,
		});

		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			return;
		}

		await fetcher(
			this.backend.profile,
			`profile/${profileId}`,
			{
				method: "POST",
				body: JSON.stringify({ shortcuts: normalizedShortcuts }),
			},
			this.backend.auth,
		);
	}

	async updateProfileHiddenBots(
		profile: ISettingsProfile,
		hiddenBots: string[],
	): Promise<void> {
		const profileId = profile.hub_profile.id;
		if (!profileId) {
			throw new Error("Profile ID is required");
		}
		// The revision bump makes the profile sync upload the list; signed out it stays on this device.
		profile.hub_profile.hidden_bots = await invoke<string[]>(
			"profile_update_hidden_bots",
			{ profileId, hiddenBots },
		);
	}

	async updateProfilePinnedBots(
		profile: ISettingsProfile,
		pinnedBots: string[],
	): Promise<void> {
		const profileId = profile.hub_profile.id;
		if (!profileId) {
			throw new Error("Profile ID is required");
		}
		profile.hub_profile.pinned_bots = await invoke<string[]>(
			"profile_update_pinned_bots",
			{ profileId, pinnedBots },
		);
	}

	async createPAT(
		name: string,
		validUntil?: Date,
		permissions?: number,
	): Promise<{ pat: string; permission: number }> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		const unix = validUntil
			? Math.floor(validUntil.getTime() / 1000)
			: undefined;

		const result = await fetcher<{
			pat: string;
			permission: number;
		}>(
			this.backend.profile,
			"user/pat",
			{
				method: "PUT",
				body: JSON.stringify({ name, valid_until: unix, permissions }),
			},
			this.backend.auth,
		);

		return result;
	}

	async getPATs(): Promise<
		{
			id: string;
			name: string;
			created_at: string;
			valid_until: string | null;
			permission: number;
		}[]
	> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		const result = await fetcher<
			{
				id: string;
				name: string;
				created_at: string;
				valid_until: string | null;
				permission: number;
			}[]
		>(
			this.backend.profile,
			"user/pat",
			{
				method: "GET",
			},
			this.backend.auth,
		);

		return normalizePersonalAccessTokens(result);
	}

	async deletePAT(id: string): Promise<void> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		await fetcher(
			this.backend.profile,
			`user/pat/${id}`,
			{
				method: "DELETE",
			},
			this.backend.auth,
		);

		return;
	}

	async getQuotaOperations(cursor?: string): Promise<QuotaOperationsPage> {
		if (!this.backend.profile || !this.backend.auth)
			throw new Error("Profile or auth context not available");
		const page = await fetcher<QuotaOperationsPage>(
			this.backend.profile,
			`user/usage/operations?limit=20${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ""}`,
			{ method: "GET" },
			this.backend.auth,
		);
		if (!isRecord(page)) {
			throw new Error("Unexpected response from user/usage/operations");
		}
		return { ...page, items: asArray(page.items) };
	}

	async getQuotaOperationDetail(id: string): Promise<QuotaOperationDetail> {
		if (!this.backend.profile || !this.backend.auth)
			throw new Error("Profile or auth context not available");
		const detail = await fetcher<QuotaOperationDetail>(
			this.backend.profile,
			`user/usage/operations/${encodeURIComponent(id)}`,
			{ method: "GET" },
			this.backend.auth,
		);
		if (!isRecord(detail)) {
			throw new Error(`Unexpected response from user/usage/operations/${id}`);
		}
		return detail;
	}

	async getQuotaUsage(includeHistory = true): Promise<QuotaOverview> {
		if (!this.backend.profile || !this.backend.auth)
			throw new Error("Profile or auth context not available");
		const overview = await fetcher<QuotaOverview>(
			this.backend.profile,
			`user/usage/quotas?includeHistory=${includeHistory}`,
			{ method: "GET" },
			this.backend.auth,
		);
		if (!isRecord(overview)) {
			throw new Error("Unexpected response from user/usage/quotas");
		}
		return {
			...overview,
			resources: asArray(overview.resources),
			usage: asArray(overview.usage),
		};
	}

	async getPricing(): Promise<IPricingResponse> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		const result = await fetcher<IPricingResponse>(
			this.backend.profile,
			"user/pricing",
			{ method: "GET" },
			this.backend.auth,
		);

		if (!isRecord(result)) {
			throw new Error("Unexpected response from user/pricing");
		}
		return { ...result, tiers: isRecord(result.tiers) ? result.tiers : {} };
	}

	async createSubscription(
		request: ISubscribeRequest,
	): Promise<ISubscribeResponse> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		const result = await fetcher<ISubscribeResponse>(
			this.backend.profile,
			"user/subscribe",
			{
				method: "POST",
				body: JSON.stringify(request),
			},
			this.backend.auth,
		);

		return result;
	}

	async getBillingSession(): Promise<IBillingSession> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		const result = await fetcher<IBillingSession>(
			this.backend.profile,
			"user/billing",
			{ method: "GET" },
			this.backend.auth,
		);

		return result;
	}

	async getAccountDeletion(): Promise<IAccountDeletionStatus> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		return fetcher<IAccountDeletionStatus>(
			this.backend.profile,
			"user/deletion",
			{ method: "GET" },
			this.backend.auth,
		);
	}

	async requestAccountDeletion(): Promise<IAccountDeletionStatus> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		return fetcher<IAccountDeletionStatus>(
			this.backend.profile,
			"user/deletion",
			{
				method: "POST",
				body: JSON.stringify({ confirmation: "DELETE" }),
			},
			this.backend.auth,
		);
	}

	async restoreAccount(): Promise<IAccountDeletionStatus> {
		if (!this.backend.profile || !this.backend.auth) {
			throw new Error("Profile or auth context not available");
		}

		return fetcher<IAccountDeletionStatus>(
			this.backend.profile,
			"user/deletion",
			{ method: "DELETE" },
			this.backend.auth,
		);
	}

	async getUserWidgets(language?: string): Promise<IUserWidgetInfo[]> {
		const mergedWidgets = new Map<string, IUserWidgetInfo>();

		// First, get all local apps and their widgets
		try {
			const localApps =
				await invoke<[{ id: string }, IMetadata | undefined][]>("get_apps");
			for (const [app] of localApps) {
				try {
					const widgets = await invoke<{ id: string }[]>("get_widgets", {
						appId: app.id,
					});
					for (const widget of widgets) {
						try {
							const metadata = await invoke<IMetadata | null>(
								"get_widget_meta",
								{
									appId: app.id,
									widgetId: widget.id,
									language,
								},
							);
							const widgetName =
								typeof metadata?.name === "string" ? metadata.name.trim() : "";
							if (!widgetName || widgetName === widget.id) continue;

							const key = `${app.id}:${widget.id}`;
							mergedWidgets.set(key, {
								appId: app.id,
								widgetId: widget.id,
								metadata: {
									name: widgetName,
									description: metadata?.description ?? "",
									thumbnail: metadata?.thumbnail ?? null,
									tags: metadata?.tags ?? [],
									icon: metadata?.icon ?? null,
									preview_media: metadata?.preview_media ?? [],
								},
							});
						} catch {
							// Widgets without metadata names are intentionally omitted.
						}
					}
				} catch {
					// Failed to get widgets for this app, continue
				}
			}
		} catch (error) {
			console.warn("Failed to get local widgets:", error);
		}

		// If logged in, merge with remote widgets (remote takes precedence for metadata)
		if (
			this.backend.profile &&
			this.backend.auth &&
			this.hasRemoteAccessToken()
		) {
			try {
				const queryParams = language
					? `?language=${encodeURIComponent(language)}`
					: "";
				const remoteWidgets = await fetcher<[string, string, IMetadata][]>(
					this.backend.profile,
					`user/widgets${queryParams}`,
					{ method: "GET", timeoutMs: HUB_REFRESH_TIMEOUT_MS },
					this.backend.auth,
				);

				for (const entry of asArray(remoteWidgets)) {
					if (!Array.isArray(entry)) continue;
					const [appId, widgetId, metadata] = entry;
					const widgetName =
						typeof metadata?.name === "string" ? metadata.name.trim() : "";
					if (!widgetName || widgetName === widgetId) continue;

					const key = `${appId}:${widgetId}`;
					mergedWidgets.set(key, {
						appId,
						widgetId,
						metadata: {
							name: widgetName,
							description: metadata?.description ?? "",
							thumbnail: metadata?.thumbnail,
							tags: asArray(metadata?.tags),
							icon: metadata?.icon,
							preview_media: asArray(metadata?.preview_media),
						},
					});
				}
			} catch (error) {
				console.warn("Failed to get remote widgets:", error);
			}
		}

		return Array.from(mergedWidgets.values());
	}

	private resolveTemplateHubOrigin(hubOrigin?: string): string {
		const fixedHub = process.env.NEXT_PUBLIC_API_URL;
		if (fixedHub !== undefined) {
			const fixedOrigin = profileHubOrigin(fixedHub);
			if (hubOrigin?.trim() && profileHubOrigin(hubOrigin) !== fixedOrigin) {
				throw new Error("This desktop build is configured for a fixed hub.");
			}
			return fixedOrigin;
		}
		if (hubOrigin?.trim()) {
			return profileHubOrigin(hubOrigin);
		}
		return getApiOrigin(this.backend.profile);
	}

	async getProfileTemplates(hubOrigin?: string): Promise<IProfile[]> {
		const origin = this.resolveTemplateHubOrigin(hubOrigin);
		const response = await tauriFetch(`${origin}/api/v1/info/profiles`, {
			method: "GET",
			headers: { Accept: "application/json" },
		});
		if (!response.ok) {
			throw new Error(
				`Failed to load profile templates (${response.status} ${response.statusText})`,
			);
		}
		const payload: unknown = await response.json();
		return Array.isArray(payload) ? (payload as IProfile[]) : [];
	}

	async instantiateProfileTemplate(
		request: IInstantiateProfileTemplateRequest,
		hubOrigin?: string,
	): Promise<IInstantiateProfileTemplateResponse> {
		const targetOrigin = this.resolveTemplateHubOrigin(hubOrigin);
		const currentOrigin = this.backend.profile
			? getApiOrigin(this.backend.profile)
			: null;
		const canUseHubAuth = Boolean(
			this.backend.profile &&
				this.backend.auth &&
				this.hasRemoteAccessToken() &&
				currentOrigin === targetOrigin,
		);

		if (canUseHubAuth && this.backend.profile && this.backend.auth) {
			const raw = await fetcher<{
				profile: OnlineProfile;
				joined_app_ids?: string[];
				already_member_app_ids?: string[];
				skipped_app_ids?: string[];
				created_bots?: IInstantiateProfileTemplateResponse["created_bots"];
				skipped_bots?: IInstantiateProfileTemplateResponse["skipped_bots"];
			}>(
				this.backend.profile,
				"profile/from-template",
				{
					method: "POST",
					headers: { "Content-Type": "application/json" },
					body: JSON.stringify({
						template_id: request.template_id,
						...(request.profile_id ? { profile_id: request.profile_id } : {}),
						...(request.name !== undefined ? { name: request.name } : {}),
						...(request.description !== undefined
							? { description: request.description }
							: {}),
						hub: targetOrigin,
					}),
				},
				this.backend.auth,
			);

			const localProfile: ISettingsProfile = toLocalProfile(raw.profile);
			localProfile.hub_profile.hub = targetOrigin;
			localProfile.hub_profile.secure = targetOrigin.startsWith("https://");
			await invoke("upsert_profile", { profile: localProfile });

			const createdBots = raw.created_bots ?? [];
			if (createdBots.length > 0) {
				const createdIds = createdBots.map((bot) => bot.id);
				const allProfiles =
					await invoke<Record<string, ISettingsProfile>>("get_profiles");
				for (const [id, existing] of Object.entries(allProfiles ?? {})) {
					if (id === localProfile.hub_profile.id) continue;
					const existingHidden = existing.hub_profile.hidden_bots ?? [];
					const mergedHidden = Array.from(
						new Set([...existingHidden, ...createdIds]),
					);
					if (mergedHidden.length !== existingHidden.length) {
						await invoke("upsert_profile", {
							profile: {
								...existing,
								hub_profile: {
									...existing.hub_profile,
									hidden_bots: mergedHidden,
								},
							},
						});
					}
				}
			}

			window.dispatchEvent(new CustomEvent("flow-like:profile-sync"));
			return {
				profile: localProfile.hub_profile,
				joined_app_ids: raw.joined_app_ids ?? [],
				already_member_app_ids: raw.already_member_app_ids ?? [],
				skipped_app_ids: raw.skipped_app_ids ?? [],
				created_bots: createdBots,
				skipped_bots: raw.skipped_bots ?? [],
				mode: "hub",
			};
		}

		// Signed-out or unauthenticated custom hub: create local profile from public template metadata.
		const templates = await this.getProfileTemplates(targetOrigin);
		const template = templates.find(
			(item) => (item.id ?? item.name) === request.template_id,
		);
		if (!template) {
			throw new Error("Starter profile template not found on this hub.");
		}
		const now = new Date().toISOString();
		const localProfile: ISettingsProfile = {
			hub_profile: {
				id: request.profile_id || createId(),
				name: request.name?.trim() || template.name,
				description:
					request.description !== undefined
						? request.description
						: (template.description ?? null),
				icon: template.icon ?? null,
				thumbnail: template.thumbnail ?? null,
				interests: template.interests ?? [],
				tags: template.tags ?? [],
				theme: template.theme ?? null,
				home_layout: null,
				home_default_id: template.id ?? null,
				hidden_bots: [],
				pinned_bots: [],
				bits: template.bits ?? [],
				apps: template.apps ?? [],
				custom_bits: [],
				shortcuts: [],
				hub: targetOrigin,
				secure: targetOrigin.startsWith("https://"),
				hubs: [targetOrigin],
				settings: template.settings ?? {
					connection_mode: IConnectionMode.Simplebezier,
				},
				created: now,
				updated: now,
			},
			execution_settings: {
				gpu_mode: true,
				max_context_size: 32000,
			},
			created: now,
			updated: now,
		};

		await invoke("upsert_profile", { profile: localProfile });
		window.dispatchEvent(new CustomEvent("flow-like:profile-sync"));
		return {
			profile: localProfile.hub_profile,
			joined_app_ids: [],
			already_member_app_ids: [],
			skipped_app_ids: [],
			created_bots: [],
			skipped_bots: [],
			mode: "local_only",
		};
	}

	async getUserTemplates(language?: string): Promise<IUserTemplateInfo[]> {
		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.hasRemoteAccessToken()
		) {
			return [];
		}

		const queryParams = language
			? `?language=${encodeURIComponent(language)}`
			: "";
		const result = await fetcher<[string, string, IMetadata][]>(
			this.backend.profile,
			`user/templates${queryParams}`,
			{ method: "GET" },
			this.backend.auth,
		);

		return asArray(result)
			.filter((entry) => Array.isArray(entry))
			.map(([appId, templateId, metadata]) => ({
				appId,
				templateId,
				metadata: {
					name: metadata?.name ?? templateId,
					description: metadata?.description ?? "",
					thumbnail: metadata?.thumbnail,
					tags: asArray(metadata?.tags),
					icon: metadata?.icon,
					preview_media: asArray(metadata?.preview_media),
				},
			}));
	}
}
