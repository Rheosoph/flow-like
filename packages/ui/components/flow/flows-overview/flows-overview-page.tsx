"use client";

import { useTranslation } from "@flow-like/locales";
import type { UseQueryResult } from "@tanstack/react-query";
import {
	LoaderCircleIcon,
	SearchIcon,
	WorkflowIcon,
	XIcon,
} from "lucide-react";
import { useCallback, useMemo, useRef, useState } from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import { useSearch } from "../../../hooks/use-search-index";
import {
	ASSESSMENT_DIMENSIONS,
	type IAssessmentDimension,
} from "../../../lib/board-assessment";
import {
	type IAssessmentBand,
	bandDescription,
	bandLabel,
	dimensionLabel,
	gradeBand,
} from "../../../lib/board-assessment-view";
import { asArray } from "../../../lib/response-shape";
import type { IBoardSummary } from "../../../lib/schema/flow/board-summary";
import { cn } from "../../../lib/utils";
import { useBackend } from "../../../state/backend-state";
import type { IApp } from "../../../types";
import { useProjectRuns } from "../../settings/dashboard/use-project-runs";
import { Button } from "../../ui/button";
import { Card } from "../../ui/card";
import { Input } from "../../ui/input";
import { Skeleton } from "../../ui/skeleton";
import { BAND_SQUARE, BAND_TEXT } from "../assessment/assessment-tokens";
import {
	type FlowLibraryBoardCreationState,
	FlowLibraryCreateDialog,
} from "../flow-library";
import { FlowScoreCard } from "./flow-score-card";
import { FlowsExecutionsRail } from "./flows-executions-rail";
import {
	BAND_ORDER,
	type IFlowRow,
	appWideWorstGrade,
	buildFlowRows,
	buildRouteByPage,
	groupIntoBands,
	indexPages,
	sortRows,
} from "./flows-overview-model";

/** How long a card stays ringed after being reached from the timeline. */
const HIGHLIGHT_MS = 2400;

function DimensionControl({
	rows,
	sortDimension,
	onSort,
}: Readonly<{
	rows: IFlowRow[];
	sortDimension: IAssessmentDimension | null;
	onSort: (dimension: IAssessmentDimension | null) => void;
}>) {
	const { t } = useTranslation("flow");
	return (
		<div className="no-scrollbar inline-flex max-w-full items-center gap-0.5 overflow-x-auto rounded-md border bg-muted/40 p-0.5">
			<button
				type="button"
				aria-pressed={sortDimension === null}
				onClick={() => onSort(null)}
				className={cn(
					"inline-flex h-7 shrink-0 items-center gap-1.5 rounded px-2.5 text-xs font-medium transition-colors",
					sortDimension === null
						? "bg-card text-foreground"
						: "text-muted-foreground hover:text-foreground",
				)}
			>
				{t("weakestFirst", "Weakest first")}
			</button>
			{ASSESSMENT_DIMENSIONS.map((dimension) => {
				const worst = appWideWorstGrade(rows, dimension);
				const active = sortDimension === dimension;
				const categoryLabel = dimensionLabel(dimension, t);
				return (
					<button
						key={dimension}
						type="button"
						aria-pressed={active}
						onClick={() => onSort(active ? null : dimension)}
						title={t("sortEveryBandByVal", "Sort every band by {{val}}", {
							val: categoryLabel,
						})}
						className={cn(
							"inline-flex h-7 shrink-0 items-center gap-1.5 rounded px-2.5 text-xs font-medium transition-colors",
							active
								? "bg-card text-foreground"
								: "text-muted-foreground hover:text-foreground",
						)}
					>
						{categoryLabel}
						{worst !== undefined ? (
							<span
								className={cn(
									"font-mono text-[11px] font-semibold",
									BAND_TEXT[gradeBand(worst)],
								)}
							>
								{worst}
							</span>
						) : null}
					</button>
				);
			})}
		</div>
	);
}

function BandSection({
	band,
	rows,
	children,
}: Readonly<{
	band: IAssessmentBand;
	rows: IFlowRow[];
	children: React.ReactNode;
}>) {
	const { t } = useTranslation("flow");
	if (rows.length === 0) return null;
	const label = bandLabel(band, t);
	const description = bandDescription(band, t);
	return (
		<section className="flex flex-col gap-2.5">
			<div className="flex items-baseline gap-2">
				<span
					className={cn(
						"h-2.5 w-2.5 shrink-0 self-center rounded-[3px]",
						BAND_SQUARE[band],
					)}
				/>
				<h3 className="text-[11px] font-semibold uppercase tracking-[0.12em] text-foreground/80">
					{label}
				</h3>
				<span className="font-mono text-[11px] tabular-nums text-muted-foreground">
					{rows.length}
				</span>
				<span className="text-[11px] italic text-muted-foreground/60">
					{description}
				</span>
			</div>
			{children}
		</section>
	);
}

export interface FlowsOverviewPageProps {
	appId: string;
	app?: IApp;
	boards: UseQueryResult<IBoardSummary[]>;
	boardCreation: FlowLibraryBoardCreationState;
	setBoardCreation: React.Dispatch<
		React.SetStateAction<FlowLibraryBoardCreationState>
	>;
	onCreateBoard: (boardId: string) => Promise<void>;
	onOpenBoard: (boardId: string) => Promise<void>;
	onDeleteBoard: (boardId: string) => Promise<void>;
	boardHref?: (boardId: string) => string;
	pageHref?: (pageId: string, boardId: string) => string;
	eventsHref?: string;
}

export function FlowsOverviewPage({
	appId,
	app,
	boards,
	boardCreation,
	setBoardCreation,
	onCreateBoard,
	onOpenBoard,
	onDeleteBoard,
	boardHref,
	pageHref,
	eventsHref,
}: Readonly<FlowsOverviewPageProps>) {
	const { t } = useTranslation("flow");
	const backend = useBackend();
	const enabled = appId.length > 0;
	const loading = boards.isLoading && boards.data === undefined;
	const loadingBoardIds =
		app?.id === appId ? Array.from(new Set(asArray(app.boards))) : [];
	const hasLoadingFlows = loading && loadingBoardIds.length > 0;

	// One app-wide call each, rather than one per card.
	const pages = useInvoke(
		backend.pageState.getPages,
		backend.pageState,
		[appId],
		enabled,
	);
	const events = useInvoke(
		backend.eventState.getEvents,
		backend.eventState,
		[appId],
		enabled,
	);
	const routes = useInvoke(
		backend.routeState.getRoutes,
		backend.routeState,
		[appId],
		enabled,
	);
	const runs = useProjectRuns(enabled ? appId : undefined, boards.data);

	const [query, setQuery] = useState("");
	const [sortDimension, setSortDimension] =
		useState<IAssessmentDimension | null>(null);
	const [expandedId, setExpandedId] = useState<string | null>(null);
	const [highlightedId, setHighlightedId] = useState<string | null>(null);
	const cardRefs = useRef(new Map<string, HTMLDivElement>());
	const highlightTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

	const eventList = useMemo(() => asArray(events.data), [events.data]);
	const pageIndex = useMemo(
		() =>
			pages.data === undefined
				? undefined
				: indexPages(appId, asArray(pages.data)),
		[appId, pages.data],
	);
	const routeByPage = useMemo(
		() => buildRouteByPage(eventList, asArray(routes.data)),
		[eventList, routes.data],
	);

	const rows = useMemo(
		() => buildFlowRows(asArray(boards.data), eventList, pageIndex),
		[boards.data, eventList, pageIndex],
	);

	const matchedRows = useSearch(rows, query, {
		fields: ["board.name", "board.description", "board.stage", "versionLabel"],
		extract: (row) =>
			[
				...row.pages.map((page) => page.name),
				...row.bindings.map((event) => event.name),
			].join(" "),
		boost: { "board.name": 3 },
	});

	const bands = useMemo(
		() => groupIntoBands(sortRows(matchedRows, sortDimension)),
		[matchedRows, sortDimension],
	);

	const visibleCount = useMemo(
		() =>
			BAND_ORDER.reduce(
				(total, band) => total + (bands.get(band)?.length ?? 0),
				0,
			),
		[bands],
	);

	const registerCard = useCallback(
		(boardId: string, element: HTMLDivElement | null) => {
			if (element) cardRefs.current.set(boardId, element);
			else cardRefs.current.delete(boardId);
		},
		[],
	);

	const handleSelectRun = useCallback((boardId: string) => {
		setHighlightedId(boardId);
		cardRefs.current
			.get(boardId)
			?.scrollIntoView({ block: "center", behavior: "smooth" });
		if (highlightTimer.current) clearTimeout(highlightTimer.current);
		highlightTimer.current = setTimeout(
			() => setHighlightedId(null),
			HIGHLIGHT_MS,
		);
	}, []);

	const handleToggle = useCallback((boardId: string) => {
		setExpandedId((current) => (current === boardId ? null : boardId));
	}, []);

	const handleOpen = useCallback(
		(boardId: string) => {
			void onOpenBoard(boardId);
		},
		[onOpenBoard],
	);

	return (
		<div className="flex min-h-0 w-full flex-1 flex-col gap-5">
			<header className="flex flex-col gap-3">
				<div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
					<div className="min-w-0">
						<h1 className="text-xl font-semibold tracking-tight">
							{t("flows", "Flows")}
						</h1>
						<p className="mt-0.5 text-xs text-muted-foreground">
							{t(
								"flowsGradedByFindings",
								"Graded by open findings: what the nodes do with data, judged against your models and policies. Using AI alone never lowers a grade.",
							)}
						</p>
					</div>
					<div className="flex items-center gap-2">
						<div className="relative w-full sm:w-64">
							<SearchIcon className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground/60" />
							<Input
								value={query}
								onChange={(event) => setQuery(event.target.value)}
								placeholder={t(
									"searchFlowsPagesEvents",
									"Search flows, pages, events…",
								)}
								aria-label={t("searchFlows", "Search flows")}
								className="h-9 border-border/60 bg-muted/40 pl-9 text-sm focus:bg-background"
							/>
							{query ? (
								<button
									type="button"
									onClick={() => setQuery("")}
									aria-label={t("clearSearch", "Clear search")}
									className="absolute right-3 top-1/2 -translate-y-1/2 text-muted-foreground/60 transition-colors hover:text-foreground"
								>
									<XIcon className="size-3.5" />
								</button>
							) : null}
						</div>
						<FlowLibraryCreateDialog
							boardCreation={boardCreation}
							setBoardCreation={setBoardCreation}
							onCreateBoard={onCreateBoard}
						/>
					</div>
				</div>

				{rows.length > 0 ? (
					<div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
						<DimensionControl
							rows={rows}
							sortDimension={sortDimension}
							onSort={setSortDimension}
						/>
					</div>
				) : hasLoadingFlows ? (
					<Skeleton aria-hidden className="h-9 w-full max-w-2xl" />
				) : null}
			</header>

			<div className="flex min-h-0 flex-1 flex-col gap-6 min-[1120px]:flex-row min-[1120px]:items-start">
				<div className="flex min-w-0 flex-1 flex-col gap-7 pb-6">
					{loading ? (
						<div className="flex flex-col gap-2.5">
							<output
								className={
									hasLoadingFlows
										? "sr-only"
										: "flex items-center gap-2 py-3 text-sm text-muted-foreground"
								}
							>
								<LoaderCircleIcon aria-hidden className="size-4 animate-spin" />
								{t("loadingFlows", "Loading flows…")}
							</output>
							{hasLoadingFlows ? (
								<div aria-hidden className="flex flex-col gap-2.5">
									<Skeleton className="h-4 w-48" />
									<div
										className="grid items-start gap-3"
										style={{
											gridTemplateColumns:
												"repeat(auto-fill, minmax(min(348px, 100%), 1fr))",
										}}
									>
										{loadingBoardIds.map((boardId) => (
											<Card
												key={boardId}
												className="gap-3 border-border/60 bg-card/80 p-3"
											>
												<Skeleton className="h-9 w-3/4" />
												<Skeleton className="h-10 w-full" />
												<Skeleton className="h-4 w-1/2" />
												<Skeleton className="h-6 w-2/3" />
												<Skeleton className="h-8 w-full" />
											</Card>
										))}
									</div>
								</div>
							) : null}
						</div>
					) : rows.length === 0 ? (
						<EmptyFlows
							boardCreation={boardCreation}
							setBoardCreation={setBoardCreation}
						/>
					) : visibleCount === 0 ? (
						<p className="rounded-xl border border-dashed border-border/60 px-6 py-12 text-center text-sm text-muted-foreground">
							{t(
								"noFlowMatchesLdquoqueryrdquo",
								"No flow matches “{{query}}”.",
								{ query },
							)}
						</p>
					) : (
						BAND_ORDER.map((band) => {
							const bandRows = bands.get(band) ?? [];
							return (
								<BandSection key={band} band={band} rows={bandRows}>
									<div
										className="grid items-start gap-3"
										style={{
											gridTemplateColumns:
												"repeat(auto-fill, minmax(min(348px, 100%), 1fr))",
										}}
									>
										{bandRows.map((row) => (
											<FlowScoreCard
												key={row.board.id}
												appId={appId}
												row={row}
												expanded={expandedId === row.board.id}
												highlighted={highlightedId === row.board.id}
												routeByPage={routeByPage}
												healthByEvent={runs.byEvent}
												boardHref={boardHref?.(row.board.id)}
												pageHref={pageHref}
												eventsHref={eventsHref}
												onToggle={handleToggle}
												onOpenBoard={handleOpen}
												onDeleteBoard={onDeleteBoard}
												registerCard={registerCard}
											/>
										))}
									</div>
								</BandSection>
							);
						})
					)}
				</div>

				{rows.length > 0 ? (
					<FlowsExecutionsRail
						runs={runs}
						rows={rows}
						events={eventList}
						onSelectRun={handleSelectRun}
					/>
				) : hasLoadingFlows ? (
					<div aria-hidden className="w-full shrink-0 min-[1120px]:w-84">
						<Skeleton className="h-48 w-full rounded-xl" />
					</div>
				) : null}
			</div>
		</div>
	);
}

function EmptyFlows({
	boardCreation,
	setBoardCreation,
}: Readonly<{
	boardCreation: FlowLibraryBoardCreationState;
	setBoardCreation: React.Dispatch<
		React.SetStateAction<FlowLibraryBoardCreationState>
	>;
}>) {
	const { t } = useTranslation("flow");
	return (
		<Card className="items-center justify-center gap-3 border-dashed border-border/60 bg-card/60 py-16">
			<WorkflowIcon className="size-10 text-muted-foreground/40" />
			<div className="text-center">
				<p className="text-base font-semibold">
					{t("noFlowsYet", "No flows yet")}
				</p>
				<p className="mt-1 max-w-md text-sm text-muted-foreground">
					{t(
						"aFlowHoldsTheNodesThatDoTheWorkPlusAnyPagesBuiltOnTopOfItEventsBoundOnTheEventsPageDecideWhatStartsIt",
						"A flow holds the nodes that do the work, plus any pages built on top of it. Events bound on the Events page decide what starts it.",
					)}
				</p>
			</div>
			<Button
				data-guide="flows-create"
				onClick={() => setBoardCreation({ ...boardCreation, open: true })}
			>
				{t("createYourFirstFlow", "Create your first flow")}
			</Button>
		</Card>
	);
}
