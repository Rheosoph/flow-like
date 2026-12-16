"use client";

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { analyzeBoardQuality, governanceQuality } from "../lib/board-quality";
import type { IBoard } from "../lib/schema/flow/board";
import { useBackend } from "../state/backend-state";
import {
	type IGovernanceStatus,
	useBoardQualityStore,
} from "../state/board-quality-state";

/** Long enough to coalesce a drag or a burst of commands, short enough to feel live. */
const DEBOUNCE_MS = 400;
/**
 * The assessment is a network call against the saved board, so it waits for edits to settle
 * and for the board sync to carry them to the server.
 */
const GOVERNANCE_DEBOUNCE_MS = 1500;

type IdleWindow = Window & {
	requestIdleCallback?: (
		callback: () => void,
		options?: { timeout: number },
	) => number;
	cancelIdleCallback?: (handle: number) => void;
};

/**
 * Re-lints the board after every settled edit and publishes the report to the
 * quality store. Runs whether or not the panel is open: the rail badge and the
 * inline node marks read from the same report.
 */
export function useBoardQualityAnalysis(
	boardId: string,
	board: IBoard | undefined,
): void {
	useEffect(() => {
		if (!board) return;
		let cancelled = false;
		let idleHandle: number | undefined;
		const idle = window as IdleWindow;

		const run = () => {
			if (cancelled) return;
			useBoardQualityStore
				.getState()
				.setReport(boardId, analyzeBoardQuality(board));
		};
		const timer = window.setTimeout(() => {
			if (cancelled) return;
			if (typeof idle.requestIdleCallback === "function") {
				idleHandle = idle.requestIdleCallback(run, { timeout: 1500 });
			} else {
				run();
			}
		}, DEBOUNCE_MS);

		return () => {
			cancelled = true;
			window.clearTimeout(timer);
			if (idleHandle !== undefined) idle.cancelIdleCallback?.(idleHandle);
		};
	}, [board, boardId]);

	useEffect(
		() => () => useBoardQualityStore.getState().clear(boardId),
		[boardId],
	);
}

const revisions = new WeakMap<object, number>();
let nextRevision = 0;

/**
 * A cheap change token for a board object. Board queries share structure, so a new object
 * means changed content; the token keys the assessment query without hashing the graph.
 */
export function boardRevision(board: IBoard): number {
	const known = revisions.get(board);
	if (known !== undefined) return known;
	nextRevision += 1;
	revisions.set(board, nextRevision);
	return nextRevision;
}

/**
 * Fetches the governance assessment of the live board after edits settle and publishes it to
 * the quality store: the Quality panel's governance section, the rail badge and the canvas
 * marks read from there. `appId` undefined (a pinned version) skips it: the server assesses
 * only the live board.
 */
export function useBoardGovernanceAnalysis(
	appId: string | undefined,
	boardId: string,
	board: IBoard | undefined,
): void {
	const backend = useBackend();
	const boardRef = useRef(board);
	boardRef.current = board;
	const [revision, setRevision] = useState<number>();

	useEffect(() => {
		if (!appId || !board) return;
		const timer = window.setTimeout(
			() => setRevision(boardRevision(board)),
			GOVERNANCE_DEBOUNCE_MS,
		);
		return () => window.clearTimeout(timer);
	}, [appId, board]);

	const query = useQuery({
		queryKey: ["board-assessment", appId, boardId, revision],
		queryFn: () =>
			backend.boardState.getBoardAssessment(appId as string, boardId),
		enabled: Boolean(appId) && revision !== undefined,
		placeholderData: keepPreviousData,
		staleTime: 60_000,
		gcTime: 60_000,
		retry: 1,
	});
	const { data, isError, isFetching, isPlaceholderData } = query;

	useEffect(() => {
		if (!appId) {
			useBoardQualityStore.getState().clearGovernance(boardId);
			return;
		}
		const current = boardRef.current;
		if (!current || revision === undefined) return;
		const status: IGovernanceStatus = data
			? "ready"
			: isError
				? "error"
				: "loading";
		useBoardQualityStore.getState().setGovernance(
			boardId,
			{
				status,
				assessment: data,
				refreshing: isFetching || isPlaceholderData,
			},
			governanceQuality(current, data),
		);
	}, [appId, boardId, data, isError, isFetching, isPlaceholderData, revision]);
}
