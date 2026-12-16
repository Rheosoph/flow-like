import { create } from "zustand";
import type { IBoardAssessment } from "../lib/board-assessment";
import {
	type IBoardQualityReport,
	type IGovernanceQuality,
	type IQualityCounts,
	type IQualityMark,
	type IQualitySeverity,
	combineQualityMarks,
	emptyQualityReport,
} from "../lib/board-quality";

const INLINE_KEY = "flow-board-quality-inline";

function readInline(): boolean {
	if (typeof window === "undefined") return true;
	try {
		return window.localStorage.getItem(INLINE_KEY) !== "off";
	} catch {
		return true;
	}
}

function writeInline(inline: boolean): void {
	if (typeof window === "undefined") return;
	try {
		window.localStorage.setItem(INLINE_KEY, inline ? "on" : "off");
	} catch {
		/* private mode */
	}
}

export type IQualitySeverityFilter = Record<IQualitySeverity, boolean>;

export type IGovernanceStatus = "loading" | "ready" | "error";

/** The server's assessment of the live board, as the Quality panel shows it. */
export interface IBoardGovernance {
	status: IGovernanceStatus;
	assessment?: IBoardAssessment;
	/** A newer revision of the board is being assessed; `assessment` is the previous one. */
	refreshing: boolean;
	counts: IQualityCounts;
}

interface IBoardQualityState {
	/** boardId → the latest linter report. */
	reports: Record<string, IBoardQualityReport>;
	/** boardId → the latest governance assessment state. */
	governance: Record<string, IBoardGovernance>;
	lintMarks: Record<string, Record<string, IQualityMark>>;
	governanceMarks: Record<string, Record<string, IQualityMark>>;
	/**
	 * boardId → target id → mark, linter and governance combined. A mark object is reused across
	 * reports while its signature holds, so a node's `marks[board]?.[id]` selector returns the
	 * same reference and the node skips its re-render.
	 */
	marks: Record<string, Record<string, IQualityMark>>;
	/** Whether the canvas shows badges on affected nodes. */
	inline: boolean;
	filter: IQualitySeverityFilter;
	setReport: (boardId: string, report: IBoardQualityReport) => void;
	setGovernance: (
		boardId: string,
		governance: Omit<IBoardGovernance, "counts">,
		quality: IGovernanceQuality,
	) => void;
	/** Drops the assessment, e.g. while an old version is shown, and keeps the linter's marks. */
	clearGovernance: (boardId: string) => void;
	clear: (boardId: string) => void;
	setInline: (inline: boolean) => void;
	toggleSeverity: (severity: IQualitySeverity) => void;
}

/** Keeps every previous mark whose signature is unchanged; returns the old map if nothing moved. */
export function mergeMarks(
	previous: Record<string, IQualityMark> | undefined,
	next: Record<string, IQualityMark>,
): Record<string, IQualityMark> {
	const merged: Record<string, IQualityMark> = {};
	let changed = false;
	for (const [id, mark] of Object.entries(next)) {
		const old = previous?.[id];
		if (old && old.signature === mark.signature) {
			merged[id] = old;
		} else {
			merged[id] = mark;
			changed = true;
		}
	}
	if (
		!changed &&
		previous &&
		Object.keys(previous).length === Object.keys(merged).length
	) {
		return previous;
	}
	return merged;
}

function withMarks(
	state: IBoardQualityState,
	boardId: string,
	lint: Record<string, IQualityMark> | undefined,
	governance: Record<string, IQualityMark> | undefined,
): Pick<IBoardQualityState, "marks"> {
	const marks = mergeMarks(
		state.marks[boardId],
		combineQualityMarks(lint, governance),
	);
	return {
		marks:
			marks === state.marks[boardId]
				? state.marks
				: { ...state.marks, [boardId]: marks },
	};
}

function without<T>(record: Record<string, T>, key: string): Record<string, T> {
	if (!(key in record)) return record;
	const next = { ...record };
	delete next[key];
	return next;
}

export const useBoardQualityStore = create<IBoardQualityState>((set) => ({
	reports: {},
	governance: {},
	lintMarks: {},
	governanceMarks: {},
	marks: {},
	inline: readInline(),
	filter: { error: true, warning: true, info: true },
	setReport: (boardId, report) =>
		set((state) => ({
			reports: { ...state.reports, [boardId]: report },
			lintMarks: { ...state.lintMarks, [boardId]: report.marks },
			...withMarks(
				state,
				boardId,
				report.marks,
				state.governanceMarks[boardId],
			),
		})),
	setGovernance: (boardId, governance, quality) =>
		set((state) => ({
			governance: {
				...state.governance,
				[boardId]: { ...governance, counts: quality.counts },
			},
			governanceMarks: { ...state.governanceMarks, [boardId]: quality.marks },
			...withMarks(state, boardId, state.lintMarks[boardId], quality.marks),
		})),
	clearGovernance: (boardId) =>
		set((state) => {
			if (!state.governance[boardId] && !state.governanceMarks[boardId]) {
				return state;
			}
			return {
				governance: without(state.governance, boardId),
				governanceMarks: without(state.governanceMarks, boardId),
				...withMarks(state, boardId, state.lintMarks[boardId], undefined),
			};
		}),
	clear: (boardId) =>
		set((state) => {
			if (
				!state.reports[boardId] &&
				!state.marks[boardId] &&
				!state.governance[boardId]
			) {
				return state;
			}
			return {
				reports: without(state.reports, boardId),
				governance: without(state.governance, boardId),
				lintMarks: without(state.lintMarks, boardId),
				governanceMarks: without(state.governanceMarks, boardId),
				marks: without(state.marks, boardId),
			};
		}),
	setInline: (inline) => {
		writeInline(inline);
		set({ inline });
	},
	toggleSeverity: (severity) =>
		set((state) => ({
			filter: { ...state.filter, [severity]: !state.filter[severity] },
		})),
}));

const EMPTY_REPORT = emptyQualityReport();

export function selectQualityReport(
	boardId: string,
): (state: IBoardQualityState) => IBoardQualityReport {
	return (state) => state.reports[boardId] ?? EMPTY_REPORT;
}

export function selectGovernance(
	boardId: string,
): (state: IBoardQualityState) => IBoardGovernance | undefined {
	return (state) => state.governance[boardId];
}

/** Errors and warnings across the linter and governance: the number on the rail badge. */
export function selectQualityAttention(
	boardId: string,
): (state: IBoardQualityState) => number {
	return (state) => {
		const lint = state.reports[boardId]?.counts;
		const governance = state.governance[boardId]?.counts;
		return (
			(lint?.error ?? 0) +
			(lint?.warning ?? 0) +
			(governance?.error ?? 0) +
			(governance?.warning ?? 0)
		);
	};
}

export function selectQualityHasErrors(
	boardId: string,
): (state: IBoardQualityState) => boolean {
	return (state) =>
		(state.reports[boardId]?.counts.error ?? 0) +
			(state.governance[boardId]?.counts.error ?? 0) >
		0;
}

/** `undefined` while inline marks are off, so a node subscribes to nothing that moves. */
export function selectQualityMark(
	boardId: string,
	targetId: string,
): (state: IBoardQualityState) => IQualityMark | undefined {
	return (state) =>
		state.inline ? state.marks[boardId]?.[targetId] : undefined;
}
