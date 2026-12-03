"use client";

import { useCallback, useMemo } from "react";
import { useBackend } from "../state/backend-state";
import { useInvoke } from "./use-invoke";

export interface AppNames {
	/** False until the app list arrived, so "app unavailable" is never claimed early. */
	readonly appsLoaded: boolean;
	readonly appName: (appId: string | undefined) => string | undefined;
	readonly hasApp: (appId: string | undefined) => boolean;
}

/** Display names of the user's apps, from the cached app list. */
export function useAppNames(): AppNames {
	const backend = useBackend();
	const apps = useInvoke(backend.appState.getApps, backend.appState, []);
	const names = useMemo(
		() =>
			new Map(
				(apps.data ?? []).map(([app, metadata]) => [
					app.id,
					metadata?.name || app.id,
				]),
			),
		[apps.data],
	);
	const appName = useCallback(
		(appId: string | undefined) => (appId ? names.get(appId) : undefined),
		[names],
	);
	const hasApp = useCallback(
		(appId: string | undefined) => !!appId && names.has(appId),
		[names],
	);
	return useMemo(
		() => ({ appsLoaded: apps.isSuccess, appName, hasApp }),
		[apps.isSuccess, appName, hasApp],
	);
}
