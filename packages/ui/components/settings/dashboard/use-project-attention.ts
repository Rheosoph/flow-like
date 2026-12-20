"use client";

import { useMemo } from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import { asArray } from "../../../lib/response-shape";
import { boardListing } from "../../../lib/schema/flow/board-summary";
import { useBackend } from "../../../state/backend-state";
import { useProjectRuns } from "./use-project-runs";
import {
	useAiActStatus,
	useDashboardPermissions,
	useListingChecklist,
	useProjectSignals,
} from "./use-project-signals";

export interface ProjectAttentionOptions {
	/**
	 * Deployment-level veto on editing. It can only take rights away — what the
	 * account may actually do is resolved from its role.
	 */
	canEdit?: boolean;
	/** Keep the run health live; off where only the current count matters. */
	poll?: boolean;
}

/**
 * The reads behind the "needs you" queue and the queue itself. The dashboard
 * and the config section bar both call it, so they share every cached read and
 * always agree on what needs attention.
 *
 * Nothing app-scoped is asked for until the role is known: a read the role
 * forbids answers 403, and every consumer would render that as a zero.
 */
export function useProjectAttention(
	appId: string,
	{ canEdit = true, poll = true }: ProjectAttentionOptions = {},
) {
	const backend = useBackend();
	const permissions = useDashboardPermissions(appId, canEdit);
	const enabled = appId.length > 0;
	const enabledWithRole = enabled && !permissions.isLoading;

	const app = useInvoke(
		backend.appState.getApp,
		backend.appState,
		[appId],
		enabled,
	);
	const metadata = useInvoke(
		backend.appState.getAppMeta,
		backend.appState,
		[appId],
		enabled,
	);
	const boardSummaries = useInvoke(
		backend.boardState.getBoardSummaries,
		backend.boardState,
		[appId],
		enabledWithRole && permissions.canReadBoards,
	);
	// Names and node counts are all anyone here needs, so read summaries —
	// served from the database — instead of every board's full graph.
	const boards = useMemo(
		() => ({
			data: asArray(boardSummaries.data).map(boardListing),
			isLoading: boardSummaries.isLoading,
		}),
		[boardSummaries.data, boardSummaries.isLoading],
	);
	const events = useInvoke(
		backend.eventState.getEvents,
		backend.eventState,
		[appId],
		enabledWithRole && permissions.canListEvents,
	);
	const eventList = useMemo(() => asArray(events.data), [events.data]);

	const runs = useProjectRuns(
		appId,
		boards.data,
		enabledWithRole && permissions.canReadBoards,
		poll,
	);
	const aiAct = useAiActStatus(
		appId,
		app.data?.visibility,
		enabledWithRole && permissions.canReadCompliance,
	);
	const listing = useListingChecklist(app.data, metadata.data);
	const boardNames = useMemo(() => {
		const map = new Map<string, string>();
		for (const board of boards.data ?? []) map.set(board.id, board.name);
		return map;
	}, [boards.data]);

	const signals = useProjectSignals({
		appId,
		app: app.data,
		events: eventList,
		runs,
		aiAct,
		listingDone: listing.done,
		listingTotal: listing.total,
		boardNames,
		permissions,
	});

	return {
		permissions,
		enabledWithRole,
		app,
		metadata,
		boards,
		eventList,
		runs,
		aiAct,
		listing,
		signals,
	};
}
