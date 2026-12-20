import type { RecentAppUse } from "../../../lib/recent-apps";

export type StartAppReason = "pinned" | "used" | "library";

export interface StartAppPick {
	appId: string;
	reason: StartAppReason;
	openCount?: number;
}

export interface StartAppsInput {
	/** Pinned app ids, in pin order. */
	pinned: readonly string[];
	/** Apps opened on this device for this profile. */
	recent: readonly RecentAppUse[];
	/** The profile's apps, newest change first. */
	library: readonly string[];
	limit?: number;
}

/**
 * The apps under the start page's composer: pinned ones first, then the most opened, then the
 * profile's most recently changed apps to fill up. Only apps in `library` are shown.
 */
export function rankStartApps({
	pinned,
	recent,
	library,
	limit = 3,
}: StartAppsInput): StartAppPick[] {
	const available = new Set(library);
	const picks: StartAppPick[] = [];
	const taken = new Set<string>();
	const take = (pick: StartAppPick) => {
		if (picks.length >= limit || taken.has(pick.appId)) return;
		if (!available.has(pick.appId)) return;
		taken.add(pick.appId);
		picks.push(pick);
	};
	for (const appId of pinned) take({ appId, reason: "pinned" });
	const used = [...recent].sort(
		(a, b) =>
			b.openCount - a.openCount ||
			Date.parse(b.lastOpenedAt) - Date.parse(a.lastOpenedAt),
	);
	for (const row of used)
		take({ appId: row.appId, reason: "used", openCount: row.openCount });
	for (const appId of library) take({ appId, reason: "library" });
	return picks;
}
