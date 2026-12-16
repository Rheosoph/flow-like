import type { IBackendState } from "../state/backend-state";
import { getApiOrigin } from "./api-url";
import { withRequestDeadline } from "./request-deadline";

/** Approval belongs to a hub and app. Never restore it from an app manifest or a cached prerun. */
export async function readInterfaceApproval(
	backend: IBackendState,
	appId: string,
): Promise<boolean> {
	if (!appId || appId === "." || appId === "..") return false;
	try {
		const path = `apps/${encodeURIComponent(appId)}/interface-approval`;
		return await withRequestDeadline(
			path,
			async ({ signal }) => {
				const initial = backend.profile;
				const local = backend.isLocalOnly
					? await backend.isLocalOnly(appId)
					: await backend.isOffline(appId);
				if (local) return false;
				const profile = initial ?? (await backend.userState.getProfile());
				if (!profile || signal.aborted) return false;
				const hub = getApiOrigin(profile);
				const profileId = profile.id;
				const response = await backend.apiState.fetch<{ approved: boolean }>(
					profile,
					path,
					{ method: "GET", cache: "no-store", signal },
				);
				if (response?.approved !== true) return false;
				const current = backend.profile;
				if (!current) return !initial;
				return current.id === profileId && getApiOrigin(current) === hub;
			},
			{ timeoutMs: 5_000 },
		);
	} catch {
		// An unreachable hub or an older API leaves the usual prompts in place.
		return false;
	}
}
