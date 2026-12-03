"use client";

import { useQueries } from "@tanstack/react-query";
import { useCallback, useMemo } from "react";
import { type AppNames, useAppNames } from "../../../hooks/use-app-names";
import { useBackend } from "../../../state/backend-state";

export interface BoardNames extends AppNames {
	readonly boardName: (
		appId: string | undefined,
		boardId: string,
	) => string | undefined;
}

const summaryData = <T>(results: readonly { data?: T }[]) =>
	results.map((result) => result.data);

/** Names come from board summaries (a cached listing), never from loading boards. */
export function useBoardNames(appIds: readonly string[]): BoardNames {
	const backend = useBackend();
	const { appsLoaded, appName, hasApp } = useAppNames();
	const listedAppIds = useMemo(
		() => [...new Set(appIds)].filter((appId) => hasApp(appId)).sort(),
		[appIds, hasApp],
	);
	const summaries = useQueries({
		queries: listedAppIds.map((appId) => ({
			queryKey: ["browser-storage", "board-names", appId],
			queryFn: () => backend.boardState.getBoardSummaries(appId),
			staleTime: 5 * 60_000,
			meta: { persist: false },
		})),
		combine: summaryData,
	});
	const boardNames = useMemo(() => {
		const names = new Map<string, string>();
		summaries.forEach((boards, index) => {
			for (const board of boards ?? []) {
				names.set(`${listedAppIds[index]}\u001f${board.id}`, board.name);
			}
		});
		return names;
	}, [listedAppIds, summaries]);

	const boardName = useCallback(
		(appId: string | undefined, boardId: string) =>
			boardNames.get(`${appId ?? ""}\u001f${boardId}`),
		[boardNames],
	);
	return { appsLoaded, appName, boardName, hasApp };
}
