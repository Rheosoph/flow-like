import {
	type IAssessmentDimension,
	type IAssessmentFinding,
	type IAssessmentGrade,
	type IBoardAssessment,
	gradeRank,
	openFindings,
	worstGrade,
} from "../../../lib/board-assessment";
import {
	type IAssessmentBand,
	acceptedCount,
	dimensionGrade,
	gradeBand,
	weakestDimension,
} from "../../../lib/board-assessment-view";
import {
	type IBoardWasmUsage,
	type ILayerCounts,
	type IVariableCounts,
	boardVersionLabel,
} from "../../../lib/board-metrics";
import { ILayerType } from "../../../lib/schema/flow/board";
import type {
	IBoardEntryNode,
	IBoardSummary,
	IBoardSummaryInclude,
} from "../../../lib/schema/flow/board-summary";
import type { IEvent } from "../../../lib/schema/flow/event";
import type { PageListItem } from "../../../state/backend-state/page-state";
import type { ProjectRun } from "../../settings/dashboard/use-project-runs";

/** What the overview asks `getBoardSummaries` for. Stable, so it can sit in a query key. */
export const FLOWS_OVERVIEW_INCLUDE: IBoardSummaryInclude[] = [
	"metrics",
	"node_types",
	"assessment",
];

/** An entry node as the overview lists it: id plus a display name. */
export interface IFlowEntryPoint {
	id: string;
	name: string;
	friendly_name: string;
}

/**
 * One board, plus everything the overview needs to render it. Built from a board *summary*
 * (`getBoardSummaries(appId, FLOWS_OVERVIEW_INCLUDE)`): metrics and the assessment are computed
 * server-side, so the overview never transfers a board's graph.
 */
export interface IFlowRow {
	board: IBoardSummary;
	/** Absent on hosts that do not assess yet; the row then reads "not assessed". */
	assessment: IBoardAssessment | undefined;
	grade: IAssessmentGrade | undefined;
	band: IAssessmentBand;
	weakest: IAssessmentDimension | undefined;
	/** Open findings, most severe first. */
	findings: IAssessmentFinding[];
	accepted: number;
	entryPoints: IFlowEntryPoint[];
	connections: number;
	wasm: IBoardWasmUsage;
	variables: IVariableCounts;
	layers: ILayerCounts;
	nodeTotal: number;
	/** Joined from Events on `board_id` — never a property of the board. */
	bindings: IEvent[];
	/** Owned by the board via `page_ids`, plus every page one of its bindings serves. */
	pages: PageListItem[];
	/** Pages deleted with the board — bound pages owned elsewhere survive it. */
	ownedPageCount: number;
	versionLabel: string;
}

export interface IPageIndex {
	appId: string;
	byBoard: Map<string, PageListItem[]>;
	byId: Map<string, PageListItem>;
}

const entryPointOf = (node: IBoardEntryNode): IFlowEntryPoint => ({
	id: node.nodeId,
	name: node.nodeType,
	friendly_name: node.friendlyName || node.nodeType,
});

/**
 * Events point at boards, never the other way round, so this join is the only
 * way to know what can start a flow. A board with entry points but no row here
 * is unreachable outside the editor.
 */
export function eventsForBoard(events: IEvent[], boardId: string): IEvent[] {
	return events
		.filter((event) => event.board_id === boardId)
		.sort((a, b) => a.name.localeCompare(b.name));
}

const byName = (a: PageListItem, b: PageListItem) =>
	a.name.localeCompare(b.name);

export function indexPages(appId: string, pages: PageListItem[]): IPageIndex {
	const byBoard = new Map<string, PageListItem[]>();
	const byId = new Map<string, PageListItem>();
	for (const page of pages) {
		byId.set(page.pageId, page);
		if (!page.boardId) continue;
		const bucket = byBoard.get(page.boardId);
		if (bucket) bucket.push(page);
		else byBoard.set(page.boardId, [page]);
	}
	for (const bucket of byBoard.values()) bucket.sort(byName);
	return { appId, byBoard, byId };
}

/**
 * A page event names its board apart from the board that owns the page, so a route
 * bound to this board on Events can serve a page another board owns. A bound page the
 * listing does not carry is still named, as unavailable. `pages` is undefined until
 * the listing loads, so nothing is flagged unavailable before it can be looked up.
 */
export function pagesForBoard(
	boardId: string,
	bindings: IEvent[],
	pages: IPageIndex | undefined,
): PageListItem[] {
	if (!pages) return [];
	const byId = new Map(
		(pages.byBoard.get(boardId) ?? []).map((page) => [page.pageId, page]),
	);
	for (const event of bindings) {
		const pageId = event.default_page_id;
		if (pageId && !byId.has(pageId)) byId.set(pageId, boundPage(pages, pageId));
	}
	return [...byId.values()].sort(byName);
}

const boundPage = (pages: IPageIndex, pageId: string): PageListItem =>
	pages.byId.get(pageId) ?? {
		appId: pages.appId,
		pageId,
		name: pageId,
		unavailable: true,
	};

/**
 * A page is only reachable through a route event that names it, so the path
 * comes from `route.eventId -> event.default_page_id`, not from the page.
 */
export function buildRouteByPage(
	events: IEvent[],
	routes: readonly { path: string; eventId: string }[],
): Map<string, string> {
	const pathByEvent = new Map(
		routes.map((route) => [route.eventId, route.path]),
	);
	const routeByPage = new Map<string, string>();
	for (const event of events) {
		const pageId = event.default_page_id;
		if (!pageId || routeByPage.has(pageId)) continue;
		const path = pathByEvent.get(event.id);
		if (path) routeByPage.set(pageId, path);
	}
	return routeByPage;
}

export function buildFlowRow(
	board: IBoardSummary,
	events: IEvent[],
	pages: IPageIndex | undefined,
): IFlowRow {
	const assessment = board.assessment;
	const metrics = board.metrics;
	const bindings = eventsForBoard(events, board.id);
	return {
		board,
		assessment,
		grade: assessment?.grade,
		band: gradeBand(assessment?.grade),
		weakest: weakestDimension(assessment),
		findings: openFindings(assessment),
		accepted: acceptedCount(assessment),
		entryPoints: (board.entryNodes ?? []).map(entryPointOf),
		connections: board.connectionCount,
		wasm: {
			packageIds: metrics?.wasmPackages ?? [],
			permissions: (metrics?.wasmPermissions ??
				[]) as IBoardWasmUsage["permissions"],
		},
		variables: {
			total: metrics?.variableCounts?.total ?? board.variableCount,
			secret: metrics?.variableCounts?.secret ?? 0,
			promptedAtRuntime: metrics?.variableCounts?.promptedAtRuntime ?? 0,
		},
		layers: {
			[ILayerType.Collapsed]: metrics?.layerCounts?.collapsed ?? 0,
			[ILayerType.Function]: metrics?.layerCounts?.function ?? 0,
			[ILayerType.Macro]: metrics?.layerCounts?.macro ?? 0,
			[ILayerType.Module]: metrics?.layerCounts?.module ?? 0,
			total: metrics?.layerCounts?.total ?? board.layerCount,
		} as ILayerCounts,
		nodeTotal: metrics?.totalNodeCount ?? board.nodeCount,
		bindings,
		pages: pagesForBoard(board.id, bindings, pages),
		ownedPageCount: pages?.byBoard.get(board.id)?.length ?? 0,
		versionLabel: boardVersionLabel(board),
	};
}

export function buildFlowRows(
	boards: IBoardSummary[],
	events: IEvent[],
	pages: IPageIndex | undefined,
): IFlowRow[] {
	const unique = Array.from(
		new Map(boards.map((board) => [board.id, board])).values(),
	);
	return unique.map((board) => buildFlowRow(board, events, pages));
}

export const BAND_ORDER: IAssessmentBand[] = [
	"risk",
	"watch",
	"good",
	"unassessed",
];

/** The grade a sort compares: one dimension's, or the board's. */
function sortGrade(
	row: IFlowRow,
	dimension: IAssessmentDimension | null,
): IAssessmentGrade | undefined {
	return dimension ? dimensionGrade(row.assessment, dimension) : row.grade;
}

/** Worst grade first; unassessed boards sort last, they have nothing to compare. */
export function sortRows(
	rows: IFlowRow[],
	dimension: IAssessmentDimension | null,
): IFlowRow[] {
	const rank = (row: IFlowRow) => {
		const grade = sortGrade(row, dimension);
		return grade ? gradeRank(grade) : -1;
	};
	return [...rows].sort(
		(a, b) =>
			rank(b) - rank(a) ||
			b.findings.length - a.findings.length ||
			a.board.name.localeCompare(b.board.name),
	);
}

export function groupIntoBands(
	rows: IFlowRow[],
): Map<IAssessmentBand, IFlowRow[]> {
	const grouped = new Map<IAssessmentBand, IFlowRow[]>();
	for (const band of BAND_ORDER) grouped.set(band, []);
	for (const row of rows) grouped.get(row.band)?.push(row);
	return grouped;
}

/** The worst grade any assessed board reaches in a dimension. */
export function appWideWorstGrade(
	rows: IFlowRow[],
	dimension: IAssessmentDimension,
): IAssessmentGrade | undefined {
	return worstGrade(
		rows.flatMap((row) => {
			const grade = dimensionGrade(row.assessment, dimension);
			return grade ? [grade] : [];
		}),
	);
}

/** A link into the editor focused on one node, from the board link the host builds. */
export function withNodeParam(href: string, nodeId: string): string {
	const separator = href.includes("?") ? "&" : "?";
	return `${href}${separator}node=${encodeURIComponent(nodeId)}`;
}

export type IRunRecency = "minutes" | "hour" | "today" | "older";

export const RUN_RECENCY_ORDER: IRunRecency[] = [
	"minutes",
	"hour",
	"today",
	"older",
];

export const RUN_RECENCY_LABEL: Record<IRunRecency, string> = {
	minutes: "Last few minutes",
	hour: "Past hour",
	today: "Earlier today",
	older: "Older than a day",
};

const MINUTE_MS = 60_000;

export function recencyOf(startedAt: number, now: number): IRunRecency {
	const age = now - startedAt;
	if (age < 5 * MINUTE_MS) return "minutes";
	if (age < 60 * MINUTE_MS) return "hour";
	if (age < 24 * 60 * MINUTE_MS) return "today";
	return "older";
}

export function groupRunsByRecency(
	runs: ProjectRun[],
	now: number,
): Map<IRunRecency, ProjectRun[]> {
	const grouped = new Map<IRunRecency, ProjectRun[]>();
	for (const bucket of RUN_RECENCY_ORDER) grouped.set(bucket, []);
	for (const run of runs) grouped.get(recencyOf(run.startedAt, now))?.push(run);
	return grouped;
}
