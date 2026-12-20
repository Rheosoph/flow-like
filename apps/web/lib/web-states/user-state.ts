import type {
	IMetadata,
	IProfile,
	IProfileApp,
	IProfileShortcut,
	ISettings,
	IUserState,
} from "@flow-like/flow-like-ui";
import type {
	IHomeDefault,
	IHomeDefaults,
	IHomeLayout,
} from "@flow-like/flow-like-ui/components/home/types";
import { ApiResponseError } from "@flow-like/flow-like-ui/lib/api-error";
import type {
	AvailabilityUpdate,
	CalendarLinkRequest,
	UserAvailability,
} from "@flow-like/flow-like-ui/lib/availability";
import { normalizePersonalAccessTokens } from "@flow-like/flow-like-ui/lib/personal-access-token";
import {
	type MediaUploadResponse,
	updateAccountWithAvatar,
} from "@flow-like/flow-like-ui/lib/profile-media-upload";
import { IAppVisibility } from "@flow-like/flow-like-ui/lib/schema/app/app";
import { stableStringify } from "@flow-like/flow-like-ui/lib/stable-stringify";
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
import type { ISettingsProfile } from "@flow-like/flow-like-ui/types";
import { createId } from "@paralleldrive/cuid2";
import { type IShortcut, appsDB } from "../apps-db";
import { getPublicApiUrl } from "../public-config";
import {
	type WebBackendRef,
	apiAccountScope,
	apiDelete,
	apiGet,
	apiPatch,
	apiPost,
	apiPut,
	getApiBaseUrl,
	rememberApiAccountId,
} from "./api-utils";

// The hub serializes the sea-orm model directly: JSON key `type` with values
// "Workflow"/"System". The UI contract is `notification_type` with
// "WORKFLOW"/"SYSTEM", so map it here at the boundary.
function normalizeRemoteNotification(raw: INotification): INotification {
	const rawType =
		(raw as { notification_type?: string }).notification_type ??
		(raw as { type?: string }).type;
	return {
		...raw,
		notification_type:
			typeof rawType === "string" && rawType.toUpperCase() === "WORKFLOW"
				? "WORKFLOW"
				: "SYSTEM",
	};
}

// API returns snake_case fields, frontend expects camelCase
interface ApiProfile {
	id: string;
	name: string;
	thumbnail?: string | null;
	icon?: string | null;
	description?: string | null;
	interests?: string[] | null;
	tags?: string[] | null;
	theme?: unknown;
	settings?: unknown;
	apps?: unknown;
	shortcuts?: unknown;
	hidden_bots?: string[] | null;
	pinned_bots?: string[] | null;
	home_layout?: IHomeLayout | null;
	home_default_id?: string | null;
	bit_ids?: string[] | null;
	hub: string;
	hubs?: string[] | null;
	user_id: string;
	created_at: string;
	updated_at: string;
	deleted_at?: string | null;
}

type UpsertProfileResponse = {
	profile: ApiProfile;
};

function transformApiProfile(apiProfile: ApiProfile): IProfile {
	return {
		id: apiProfile.id,
		name: apiProfile.name,
		thumbnail: apiProfile.thumbnail,
		icon: apiProfile.icon,
		description: apiProfile.description,
		interests: apiProfile.interests ?? undefined,
		tags: apiProfile.tags ?? undefined,
		theme: apiProfile.theme,
		settings: apiProfile.settings as ISettings | undefined,
		apps: apiProfile.apps as IProfileApp[] | undefined,
		shortcuts: apiProfile.shortcuts as IProfileShortcut[] | undefined,
		hidden_bots: apiProfile.hidden_bots ?? [],
		pinned_bots: apiProfile.pinned_bots ?? [],
		home_layout: apiProfile.home_layout,
		home_default_id: apiProfile.home_default_id,
		bits: apiProfile.bit_ids ?? [],
		hub: apiProfile.hub,
		hubs: apiProfile.hubs ?? undefined,
		created: apiProfile.created_at,
		updated: apiProfile.updated_at,
	};
}

function mergeProfileAppEntry(
	existing: IProfileApp | undefined,
	update: IProfileApp,
): IProfileApp {
	return {
		...existing,
		...update,
		favorite_order: update.favorite
			? (update.favorite_order ?? existing?.favorite_order ?? null)
			: (update.favorite_order ?? null),
		pinned_order: update.pinned
			? (update.pinned_order ?? existing?.pinned_order ?? null)
			: (update.pinned_order ?? null),
	};
}

function normalizeProfileShortcut(shortcut: IProfileShortcut): IShortcut {
	return {
		...shortcut,
		appId: shortcut.appId ?? undefined,
		icon: shortcut.icon ?? undefined,
	};
}

export const PROFILE_SETUP_REQUIRED_CODE = "PROFILE_SETUP_REQUIRED";

export class ProfileSetupRequiredError extends Error {
	readonly code = PROFILE_SETUP_REQUIRED_CODE;

	constructor(message = "Select a starter profile to finish setup.") {
		super(message);
		this.name = "ProfileSetupRequiredError";
	}
}

export function isProfileSetupRequiredError(error: unknown): boolean {
	return (
		error instanceof ProfileSetupRequiredError ||
		(typeof error === "object" &&
			error !== null &&
			"code" in error &&
			(error as { code?: unknown }).code === PROFILE_SETUP_REQUIRED_CODE)
	);
}

interface RawInstantiateProfileTemplateResponse {
	profile: ApiProfile;
	joined_app_ids?: string[];
	already_member_app_ids?: string[];
	skipped_app_ids?: string[];
	created_bots?: IInstantiateProfileTemplateResponse["created_bots"];
	skipped_bots?: IInstantiateProfileTemplateResponse["skipped_bots"];
}

export class WebUserState implements IUserState {
	constructor(private readonly backend: WebBackendRef) {}
	private readonly pendingReads = new Map<
		string,
		{
			user: NonNullable<WebBackendRef["auth"]>["user"] | undefined;
			authenticated: boolean | undefined;
			origin: string;
			promise: Promise<unknown>;
		}
	>();

	private readShared<T>(path: string): Promise<T> {
		const auth = this.backend.auth;
		const origin = getApiBaseUrl();
		const pending = this.pendingReads.get(path);
		if (
			pending &&
			pending.user === auth?.user &&
			pending.authenticated === auth?.isAuthenticated &&
			pending.origin === origin
		) {
			return pending.promise as Promise<T>;
		}
		// Share synchronous fan-out (such as auth's two profile projections).
		// Any read after an await starts fresh, even while this response is pending.
		const promise = apiGet<T>(path, auth);
		const entry = {
			user: auth?.user,
			authenticated: auth?.isAuthenticated,
			origin,
			promise,
		};
		this.pendingReads.set(path, entry);
		queueMicrotask(() => {
			if (this.pendingReads.get(path) === entry) this.pendingReads.delete(path);
		});
		return promise;
	}

	async getHomeDefaults(defaultId?: string): Promise<IHomeDefaults> {
		const query = defaultId
			? `?default_id=${encodeURIComponent(defaultId)}`
			: "";
		return apiGet<IHomeDefaults>(
			`info/home-defaults${query}`,
			this.backend.auth,
		);
	}

	async saveHomeLayout(
		layout: IHomeLayout | null,
		profileId?: string,
	): Promise<IProfile> {
		const id = profileId ?? (await this.getProfile()).id;
		if (!id) throw new Error("Profile ID is required");
		const response = await apiPost<UpsertProfileResponse>(
			`profile/${encodeURIComponent(id)}`,
			{ home_layout: layout },
			this.backend.auth,
		);
		// Older hubs accept unknown fields without saving them. A 200 response
		// can only complete the save when its stored profile confirms the layout.
		if (!response?.profile || !Object.hasOwn(response.profile, "home_layout")) {
			throw new Error(
				"This server does not support saving home layouts yet. Your changes are kept as a draft.",
			);
		}
		if (
			response.profile.id !== id ||
			stableStringify(response.profile.home_layout) !== stableStringify(layout)
		) {
			throw new Error(
				"The server did not confirm your home layout. Your changes are kept as a draft. Please try saving again.",
			);
		}
		return this.prepareProfile(response.profile);
	}

	async saveHomeDefault(
		id: string,
		layout: IHomeLayout | null,
		expectedRevision?: string | null,
	): Promise<IHomeDefault | null> {
		return apiPut<IHomeDefault | null>(
			`admin/home-defaults/${encodeURIComponent(id)}`,
			{
				layout,
				expected_revision: expectedRevision ?? null,
			},
			this.backend.auth,
		);
	}

	private hasRemoteAccessToken(): boolean {
		return Boolean(
			this.backend.auth?.isAuthenticated &&
				this.backend.auth.user?.access_token,
		);
	}

	/**
	 * Local executions report the "local" sub, which no account matches —
	 * resolve it to the signed-in user, falling back to cached auth claims
	 * when the hub is unreachable.
	 */
	private async lookupCurrentUser(): Promise<IUserLookup> {
		const claims = this.backend.auth?.user?.profile;
		if (this.hasRemoteAccessToken()) {
			try {
				return await this.lookupUser((await this.getInfo()).id);
			} catch (error) {
				console.warn(
					"[WebUserState.lookupUser] falling back to auth claims for the local sub:",
					error,
				);
			}
		}

		return userLookupFromClaims(
			claims ? { ...claims, sub: "local" } : undefined,
		);
	}

	async lookupUser(userId: string): Promise<IUserLookup> {
		if (isLocalUserSub(userId)) {
			return await this.lookupCurrentUser();
		}

		return apiGet<IUserLookup>(`user/lookup/${userId}`, this.backend.auth);
	}

	/**
	 * Runs unattended behind every table that shows a user column, so it refuses
	 * to reach the hub without a token rather than spraying 401s at a session
	 * that does not exist.
	 */
	async lookupUsers(userIds: string[]): Promise<IUserLookup[]> {
		const { subs, local } = partitionLookupIds(userIds);
		const resolved: IUserLookup[] = local
			? [await this.lookupCurrentUser()]
			: [];

		if (subs.length === 0) return resolved;

		if (!this.hasRemoteAccessToken()) {
			throw new Error("The user directory is unavailable while signed out");
		}

		const batches = await Promise.all(
			chunkLookupIds(subs).map((chunk) =>
				apiPost<IUserLookup[]>(
					"user/lookup",
					{ user_ids: chunk },
					this.backend.auth,
				),
			),
		);

		for (const batch of batches) resolved.push(...(batch ?? []));
		return resolved;
	}

	/**
	 * Throws on failure on purpose: swallowing the error here renders a broken
	 * lookup as an empty directory, which is indistinguishable from "nobody
	 * matched" and hides outages from whoever is trying to invite someone.
	 */
	async searchUsers(query: string, appId?: string): Promise<IUserLookup[]> {
		const trimmed = query.trim();
		if (!trimmed) return [];

		return (
			(await apiGet<IUserLookup[]>(
				`user/search/${encodeURIComponent(trimmed)}?${new URLSearchParams({ limit: "25", ...(appId ? { app_id: appId } : {}) })}`,
				this.backend.auth,
			)) ?? []
		);
	}

	async getProjectContacts(
		appId: string,
		after?: string,
	): Promise<IProjectContactsPage> {
		const params = new URLSearchParams({ app_id: appId, limit: "500" });
		if (after) params.set("after", after);
		return apiGet<IProjectContactsPage>(
			`user/contacts?${params}`,
			this.backend.auth,
		);
	}

	async getNotifications(): Promise<INotificationsOverview> {
		if (!this.hasRemoteAccessToken()) {
			return { unread_count: 0, invites_count: 0, notifications_count: 0 };
		}

		try {
			return await apiGet<INotificationsOverview>(
				"user/notifications",
				this.backend.auth,
			);
		} catch {
			return { unread_count: 0, invites_count: 0, notifications_count: 0 };
		}
	}

	async listNotifications(
		unreadOnly?: boolean,
		notificationType?: NotificationType,
		offset?: number,
		limit?: number,
	): Promise<INotification[]> {
		const params = new URLSearchParams();
		if (unreadOnly !== undefined) params.set("unread_only", String(unreadOnly));
		if (offset !== undefined) params.set("offset", offset.toString());
		if (limit !== undefined) params.set("limit", limit.toString());
		if (notificationType) params.set("notification_type", notificationType);

		if (!this.hasRemoteAccessToken()) {
			return [];
		}

		try {
			const remote = await apiGet<INotification[]>(
				`user/notifications/list?${params}`,
				this.backend.auth,
			);
			return remote.map(normalizeRemoteNotification);
		} catch {
			return [];
		}
	}

	async markNotificationRead(notificationId: string): Promise<void> {
		await apiPost(
			`user/notifications/${notificationId}/read`,
			undefined,
			this.backend.auth,
		);
	}

	async deleteNotification(notificationId: string): Promise<void> {
		await apiDelete(`user/notifications/${notificationId}`, this.backend.auth);
	}

	async markAllNotificationsRead(): Promise<number> {
		const result = await apiPost<number | { count: number }>(
			"user/notifications/read-all",
			undefined,
			this.backend.auth,
		);
		if (typeof result === "number") {
			return result;
		}

		return result?.count ?? 0;
	}

	async registerPushTarget(
		request: IRegisterPushTargetRequest,
	): Promise<IRegisterPushTargetResponse> {
		return apiPost<IRegisterPushTargetResponse>(
			"user/push-targets/register",
			request,
			this.backend.auth,
		);
	}

	async getPushTargetStatus(deviceId: string): Promise<IPushTargetStatus> {
		return apiGet<IPushTargetStatus>(
			`user/push-targets/${encodeURIComponent(deviceId)}`,
			this.backend.auth,
		);
	}

	async setPushTargetEnabled(
		deviceId: string,
		enabled: boolean,
	): Promise<IPushTargetStatus> {
		return apiPatch<IPushTargetStatus>(
			`user/push-targets/${encodeURIComponent(deviceId)}`,
			{ push_enabled: enabled },
			this.backend.auth,
		);
	}

	private async mergeOfflineApps(profile: IProfile): Promise<IProfile> {
		if (typeof window === "undefined") return profile;

		try {
			const visibilityRecords = await appsDB.visibility.toArray();
			const offlineAppIds = new Set(
				visibilityRecords
					.filter((v) => v.visibility === IAppVisibility.Offline)
					.map((v) => v.appId),
			);

			if (offlineAppIds.size === 0) return profile;

			const localAppsKey = `flow-like-offline-apps-${profile.id}`;
			const localAppsJson = localStorage.getItem(localAppsKey);
			const localApps: IProfileApp[] = localAppsJson
				? JSON.parse(localAppsJson)
				: [];

			const localOfflineApps = localApps.filter((app) =>
				offlineAppIds.has(app.app_id),
			);

			if (localOfflineApps.length === 0) return profile;

			const appsById = new Map(
				(profile.apps ?? []).map((app) => [app.app_id, app]),
			);
			for (const localApp of localOfflineApps) {
				appsById.set(
					localApp.app_id,
					mergeProfileAppEntry(appsById.get(localApp.app_id), localApp),
				);
			}

			return {
				...profile,
				apps: Array.from(appsById.values()),
			};
		} catch {
			return profile;
		}
	}

	private async syncRemoteShortcuts(profile: IProfile): Promise<IProfile> {
		if (typeof window === "undefined" || !profile.id) return profile;
		if (!Array.isArray(profile.shortcuts)) return profile;

		try {
			const localShortcuts = await appsDB.shortcuts
				.where("profileId")
				.equals(profile.id)
				.toArray();
			const remoteShortcutIds = new Set(
				profile.shortcuts.map((shortcut) => shortcut.id),
			);

			await appsDB.transaction("rw", appsDB.shortcuts, async () => {
				for (const shortcut of profile.shortcuts ?? []) {
					await appsDB.shortcuts.put(normalizeProfileShortcut(shortcut));
				}
				for (const localShortcut of localShortcuts) {
					if (!remoteShortcutIds.has(localShortcut.id)) {
						await appsDB.shortcuts.delete(localShortcut.id);
					}
				}
			});
		} catch {
			return profile;
		}

		return profile;
	}

	private async prepareProfile(apiProfile: ApiProfile): Promise<IProfile> {
		const profile = await this.mergeOfflineApps(
			transformApiProfile(apiProfile),
		);
		return this.syncRemoteShortcuts(profile);
	}

	async getProfile(): Promise<IProfile> {
		const allApiProfiles = await this.readShared<ApiProfile[]>("profile");
		const apiProfiles = allApiProfiles?.filter((p) => !p.deleted_at) ?? [];

		if ((allApiProfiles?.length ?? 0) > 0 && apiProfiles.length === 0) {
			if (typeof window !== "undefined") {
				localStorage.removeItem("flow-like-profile-id");
			}
			throw new Error("No active profiles available");
		}

		if (apiProfiles.length > 0) {
			// Check localStorage for a preferred profile ID
			const savedProfileId =
				typeof window !== "undefined"
					? localStorage.getItem("flow-like-profile-id")
					: null;

			if (savedProfileId) {
				const savedApiProfile = apiProfiles.find(
					(p) => p.id === savedProfileId,
				);
				if (savedApiProfile) return this.prepareProfile(savedApiProfile);
			}

			// Fall back to first profile and save it
			const firstApiProfile = apiProfiles[0];
			if (typeof window !== "undefined" && firstApiProfile.id) {
				localStorage.setItem("flow-like-profile-id", firstApiProfile.id);
			}
			return this.prepareProfile(firstApiProfile);
		}

		// A failed lookup must not permanently skip the user's first profile choice.
		let templates: IProfile[];
		try {
			templates = await this.getProfileTemplates();
		} catch (error) {
			if (error instanceof ApiResponseError && error.status === 401)
				throw error;
			throw new ProfileSetupRequiredError();
		}
		if (templates.length > 0) throw new ProfileSetupRequiredError();
		return this.createEmptyProfile();
	}

	async createEmptyProfile(
		name = "Default Profile",
		description = "Your default profile",
	): Promise<IProfile> {
		const hubUrl = getPublicApiUrl();
		const newProfileId = createId();

		const newProfileResponse = await apiPost<UpsertProfileResponse>(
			`profile/${newProfileId}`,
			{
				name: name.trim() || "Default Profile",
				description: description.trim() || null,
				hub: hubUrl,
				hubs: [hubUrl],
			},
			this.backend.auth,
		);
		this.pendingReads.delete("profile");
		const newApiProfile = newProfileResponse.profile;

		if (typeof window !== "undefined" && newApiProfile.id) {
			localStorage.setItem("flow-like-profile-id", newApiProfile.id);
		}

		return this.prepareProfile(newApiProfile);
	}

	async getProfiles(): Promise<IProfile[]> {
		const allApiProfiles = await this.readShared<ApiProfile[]>("profile");
		const apiProfiles = allApiProfiles?.filter((p) => !p.deleted_at) ?? [];
		if (apiProfiles.length === 0) return [];
		return apiProfiles.map(transformApiProfile);
	}

	async getAllSettingsProfiles(): Promise<ISettingsProfile[]> {
		const profiles = await this.getProfiles();
		return profiles.map((profile) => ({
			hub_profile: profile,
			execution_settings: {
				gpu_mode: false,
				max_context_size: 8192,
			},
			updated: profile.updated ?? new Date().toISOString(),
			created: profile.created ?? new Date().toISOString(),
		}));
	}

	async getSettingsProfile(): Promise<ISettingsProfile> {
		const profile = await this.getProfile();
		return {
			hub_profile: profile,
			execution_settings: {
				gpu_mode: false,
				max_context_size: 8192,
			},
			updated: profile.updated ?? new Date().toISOString(),
			created: profile.created ?? new Date().toISOString(),
		};
	}

	async updateUser(data: IUserUpdate, avatar?: File): Promise<void> {
		await updateAccountWithAvatar(data, avatar, (body) =>
			apiPut<MediaUploadResponse>("user/info", body, this.backend.auth),
		);
	}

	async updateProfileApp(
		profile: ISettingsProfile,
		app: IProfileApp,
		operation: "Upsert" | "Remove",
	): Promise<void> {
		const profileId = profile.hub_profile.id;
		if (!profileId) {
			throw new Error("Profile ID is required");
		}

		const visibilityRecords = await appsDB.visibility.toArray();
		const offlineAppIds = new Set(
			visibilityRecords
				.filter((v) => v.visibility === IAppVisibility.Offline)
				.map((v) => v.appId),
		);
		const isOffline = offlineAppIds.has(app.app_id);

		let currentApps = [...(profile.hub_profile.apps || [])];

		if (operation === "Remove") {
			currentApps = currentApps.filter((a) => a.app_id !== app.app_id);
			await this.removeFromOfflineStorage(profileId, app.app_id);
		} else {
			const existingIndex = currentApps.findIndex(
				(a) => a.app_id === app.app_id,
			);
			const mergedApp = mergeProfileAppEntry(
				existingIndex >= 0 ? currentApps[existingIndex] : undefined,
				app,
			);
			if (existingIndex >= 0) {
				currentApps[existingIndex] = mergedApp;
			} else {
				currentApps.push(mergedApp);
			}

			if (isOffline) {
				await this.saveToOfflineStorage(profileId, mergedApp);
			}
		}

		const appsToSync = currentApps.filter((a) => !offlineAppIds.has(a.app_id));
		profile.hub_profile.apps = currentApps;

		await apiPost(
			`profile/${profileId}`,
			{ apps: appsToSync },
			this.backend.auth,
		);
	}

	async updateProfileShortcuts(
		profile: ISettingsProfile,
		shortcuts: IProfileShortcut[],
	): Promise<void> {
		const profileId = profile.hub_profile.id;
		if (!profileId) {
			throw new Error("Profile ID is required");
		}

		await apiPost(`profile/${profileId}`, { shortcuts }, this.backend.auth);
	}

	async updateProfileHiddenBots(
		profile: ISettingsProfile,
		hiddenBots: string[],
	): Promise<void> {
		const profileId = profile.hub_profile.id;
		if (!profileId) {
			throw new Error("Profile ID is required");
		}

		const response = await apiPost<UpsertProfileResponse>(
			`profile/${encodeURIComponent(profileId)}`,
			{ hidden_bots: hiddenBots },
			this.backend.auth,
		);
		// Older hubs accept the field without saving it; their stored profile has no such key.
		if (!response?.profile || !Object.hasOwn(response.profile, "hidden_bots")) {
			throw new Error("This server does not support hiding bots yet.");
		}
		profile.hub_profile.hidden_bots = response.profile.hidden_bots ?? [];
	}

	async updateProfilePinnedBots(
		profile: ISettingsProfile,
		pinnedBots: string[],
	): Promise<void> {
		const profileId = profile.hub_profile.id;
		if (!profileId) {
			throw new Error("Profile ID is required");
		}

		const response = await apiPost<UpsertProfileResponse>(
			`profile/${encodeURIComponent(profileId)}`,
			{ pinned_bots: pinnedBots },
			this.backend.auth,
		);
		if (!response?.profile || !Object.hasOwn(response.profile, "pinned_bots")) {
			throw new Error("This server does not support pinning bots yet.");
		}
		profile.hub_profile.pinned_bots = response.profile.pinned_bots ?? [];
	}

	private async saveToOfflineStorage(
		profileId: string,
		app: IProfileApp,
	): Promise<void> {
		if (typeof window === "undefined") return;

		const localAppsKey = `flow-like-offline-apps-${profileId}`;
		const localAppsJson = localStorage.getItem(localAppsKey);
		const localApps: IProfileApp[] = localAppsJson
			? JSON.parse(localAppsJson)
			: [];

		const existingIndex = localApps.findIndex((a) => a.app_id === app.app_id);
		if (existingIndex >= 0) {
			localApps[existingIndex] = app;
		} else {
			localApps.push(app);
		}

		localStorage.setItem(localAppsKey, JSON.stringify(localApps));
	}

	private async removeFromOfflineStorage(
		profileId: string,
		appId: string,
	): Promise<void> {
		if (typeof window === "undefined") return;

		const localAppsKey = `flow-like-offline-apps-${profileId}`;
		const localAppsJson = localStorage.getItem(localAppsKey);
		if (!localAppsJson) return;

		const localApps: IProfileApp[] = JSON.parse(localAppsJson);
		const filtered = localApps.filter((a) => a.app_id !== appId);
		localStorage.setItem(localAppsKey, JSON.stringify(filtered));
	}

	async getInfo(): Promise<IUserInfo> {
		const scope = apiAccountScope(this.backend);
		const info = await this.readShared<IUserInfo>("user/info");
		rememberApiAccountId(this.backend, scope, info.id);
		return info;
	}
	getAvailability(): Promise<UserAvailability> {
		return apiGet("user/availability", this.backend.auth);
	}
	updateAvailability(value: AvailabilityUpdate): Promise<UserAvailability> {
		return apiPut("user/availability", value, this.backend.auth);
	}
	clearAvailability(): Promise<UserAvailability> {
		return apiDelete("user/availability", this.backend.auth);
	}
	linkCalendar(value: CalendarLinkRequest): Promise<UserAvailability> {
		return apiPost("user/availability/calendars", value, this.backend.auth);
	}
	unlinkCalendar(id: string): Promise<UserAvailability> {
		return apiDelete(
			`user/availability/calendars/${encodeURIComponent(id)}`,
			this.backend.auth,
		);
	}
	refreshCalendars(): Promise<UserAvailability> {
		return apiPost(
			"user/availability/calendars/refresh",
			{},
			this.backend.auth,
		);
	}

	async createPAT(
		name: string,
		validUntil?: Date,
		permissions?: number,
	): Promise<{ pat: string; permission: number }> {
		return apiPut<{ pat: string; permission: number }>(
			"user/pat",
			{
				name,
				valid_until: validUntil
					? Math.floor(validUntil.getTime() / 1000)
					: undefined,
				permissions,
			},
			this.backend.auth,
		);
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
		try {
			return normalizePersonalAccessTokens(
				await apiGet("user/pat", this.backend.auth),
			);
		} catch {
			return [];
		}
	}

	async deletePAT(id: string): Promise<void> {
		await apiDelete(`user/pat/${id}`, this.backend.auth);
	}

	async getQuotaOperations(cursor?: string): Promise<QuotaOperationsPage> {
		return apiGet<QuotaOperationsPage>(
			`user/usage/operations?limit=20${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ""}`,
			this.backend.auth,
		);
	}

	async getQuotaOperationDetail(id: string): Promise<QuotaOperationDetail> {
		return apiGet<QuotaOperationDetail>(
			`user/usage/operations/${encodeURIComponent(id)}`,
			this.backend.auth,
		);
	}

	async getQuotaUsage(includeHistory = true): Promise<QuotaOverview> {
		return apiGet<QuotaOverview>(
			`user/usage/quotas?includeHistory=${includeHistory}`,
			this.backend.auth,
		);
	}

	async getPricing(): Promise<IPricingResponse> {
		return apiGet<IPricingResponse>("user/pricing", this.backend.auth);
	}

	async createSubscription(
		request: ISubscribeRequest,
	): Promise<ISubscribeResponse> {
		return apiPost<ISubscribeResponse>(
			"user/subscribe",
			request,
			this.backend.auth,
		);
	}

	async getBillingSession(): Promise<IBillingSession> {
		return apiGet<IBillingSession>("user/billing", this.backend.auth);
	}

	async getAccountDeletion(): Promise<IAccountDeletionStatus> {
		return apiGet<IAccountDeletionStatus>("user/deletion", this.backend.auth);
	}

	async requestAccountDeletion(): Promise<IAccountDeletionStatus> {
		return apiPost<IAccountDeletionStatus>(
			"user/deletion",
			{ confirmation: "DELETE" },
			this.backend.auth,
		);
	}

	async restoreAccount(): Promise<IAccountDeletionStatus> {
		return apiDelete<IAccountDeletionStatus>(
			"user/deletion",
			this.backend.auth,
		);
	}

	async getUserWidgets(language?: string): Promise<IUserWidgetInfo[]> {
		const params = language ? `?language=${language}` : "";
		try {
			const response = await apiGet<[string, string, IMetadata][]>(
				`user/widgets${params}`,
				this.backend.auth,
			);
			if (!Array.isArray(response)) return [];
			return response
				.filter(
					(entry): entry is [string, string, IMetadata] =>
						Array.isArray(entry) &&
						entry.length >= 3 &&
						typeof entry[0] === "string" &&
						entry[0] !== "" &&
						typeof entry[1] === "string" &&
						entry[1] !== "" &&
						entry[2] !== null &&
						typeof entry[2] === "object" &&
						typeof entry[2].name === "string" &&
						entry[2].name.trim() !== "",
				)
				.map(([appId, widgetId, meta]) => ({
					appId,
					widgetId,
					metadata: {
						name: meta.name.trim(),
						description: meta.description ?? "",
						thumbnail: meta.thumbnail,
						tags: meta.tags ?? [],
						icon: meta.icon,
						preview_media: meta.preview_media,
					},
				}));
		} catch {
			return [];
		}
	}

	async getProfileTemplates(): Promise<IProfile[]> {
		const templates = await apiGet<IProfile[]>(
			"info/profiles",
			this.backend.auth,
		);
		if (
			!Array.isArray(templates) ||
			(templates.length && !templates.some((item) => item?.id))
		) {
			throw new Error("The hub returned an invalid list of starter profiles.");
		}
		return templates.filter((item) => item?.id);
	}

	async instantiateProfileTemplate(
		request: IInstantiateProfileTemplateRequest,
	): Promise<IInstantiateProfileTemplateResponse> {
		const payload: IInstantiateProfileTemplateRequest = {
			template_id: request.template_id,
			...(request.profile_id ? { profile_id: request.profile_id } : {}),
			...(request.name !== undefined ? { name: request.name } : {}),
			...(request.description !== undefined
				? { description: request.description }
				: {}),
			...(request.hub !== undefined ? { hub: request.hub } : {}),
		};
		const response = await apiPost<RawInstantiateProfileTemplateResponse>(
			"profile/from-template",
			payload,
			this.backend.auth,
		);
		this.pendingReads.delete("profile");
		const prepared = await this.prepareProfile(response.profile);
		if (typeof window !== "undefined" && prepared.id) {
			localStorage.setItem("flow-like-profile-id", prepared.id);
		}
		return {
			profile: prepared,
			joined_app_ids: response.joined_app_ids ?? [],
			already_member_app_ids: response.already_member_app_ids ?? [],
			skipped_app_ids: response.skipped_app_ids ?? [],
			created_bots: response.created_bots ?? [],
			skipped_bots: response.skipped_bots ?? [],
			mode: "hub",
		};
	}

	async getUserTemplates(language?: string): Promise<IUserTemplateInfo[]> {
		const params = language ? `?language=${language}` : "";
		try {
			return await apiGet<IUserTemplateInfo[]>(
				`user/templates${params}`,
				this.backend.auth,
			);
		} catch {
			return [];
		}
	}
}
