"use client";

import { useEffect, useState } from "react";
import { useAuth } from "react-oidc-context";
import { getApiOrigin } from "../lib/api-url";
import {
	RECENT_APPS_CHANGED,
	type RecentAppUse,
	readRecentApps,
} from "../lib/recent-apps";
import { useBackend } from "../state/backend-state";

/** The API, profile and user the recent-app history is kept for. */
export function useRecentAppScope(): string[] {
	const backend = useBackend();
	const auth = useAuth();
	return [
		getApiOrigin(backend.profile),
		backend.profile?.id ?? "",
		(auth.isAuthenticated ? auth.user?.profile.sub : undefined) ?? "local",
	];
}

export function useRecentApps(scope: readonly string[]) {
	const signature = JSON.stringify(scope);
	const [snapshot, setSnapshot] = useState<{
		scope: string;
		rows: RecentAppUse[];
	}>({ scope: "", rows: [] });
	useEffect(() => {
		const refresh = () =>
			setSnapshot({
				scope: signature,
				rows: readRecentApps(JSON.parse(signature)),
			});
		refresh();
		window.addEventListener(RECENT_APPS_CHANGED, refresh);
		window.addEventListener("storage", refresh);
		return () => {
			window.removeEventListener(RECENT_APPS_CHANGED, refresh);
			window.removeEventListener("storage", refresh);
		};
	}, [signature]);
	return snapshot.scope === signature ? snapshot.rows : [];
}
