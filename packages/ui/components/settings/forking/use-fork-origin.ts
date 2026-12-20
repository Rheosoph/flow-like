"use client";

import { useTranslation } from "@flow-like/locales";
import { useMemo } from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import { useBackend } from "../../../state/backend-state";

/**
 * Prefer the viewer's library, then try the Store. The desktop caches
 * getAppMeta results locally even for projects outside the library.
 */
export function useForkOrigin(sourceId: string) {
	const backend = useBackend();
	const { i18n } = useTranslation();
	const library = useInvoke(backend.appState.getApps, backend.appState, []);
	const own = useMemo(
		() => library.data?.find(([app]) => app.id === sourceId),
		[library.data, sourceId],
	);
	const store = useInvoke(
		backend.appState.searchApps,
		backend.appState,
		[sourceId, undefined, i18n.language],
		library.isFetched && !own,
	);
	const listed = store.data?.find(([app]) => app.id === sourceId);
	const source = own ?? listed;
	const origin = source
		? {
				name: source[1]?.name || sourceId,
				href: `${own ? "/library/config" : "/store"}?id=${encodeURIComponent(sourceId)}`,
			}
		: undefined;
	const loading = !library.isFetched || (!own && store.isLoading);
	return { origin, loading };
}
