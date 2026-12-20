"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ChevronDownIcon,
	ChevronRightIcon,
	FileTextIcon,
	ShieldIcon,
	Trash2Icon,
} from "lucide-react";
import { useMemo } from "react";
import {
	dimensionGrade,
	dimensionLabel,
} from "../../../lib/board-assessment-view";
import { appDenProps } from "../../../lib/bot-den/app-targets";
import { cn } from "../../../lib/utils";
import type { PageListItem } from "../../../state/backend-state/page-state";
import type { SurfaceRunHealth } from "../../settings/dashboard/use-project-runs";
import {
	AlertDialog,
	AlertDialogAction,
	AlertDialogCancel,
	AlertDialogContent,
	AlertDialogDescription,
	AlertDialogFooter,
	AlertDialogHeader,
	AlertDialogTitle,
	AlertDialogTrigger,
} from "../../ui/alert-dialog";
import { Button } from "../../ui/button";
import { Card } from "../../ui/card";
import { Collapsible, CollapsibleContent } from "../../ui/collapsible";
import {
	AssessmentFindingItem,
	DimensionGrades,
	GradeBadge,
	type IFindingNodeTarget,
	ProfileChips,
} from "../assessment/assessment-parts";
import { BAND_TEXT } from "../assessment/assessment-tokens";
import { FlowCardBindings, FlowCardEntryPoints } from "./flow-card-bindings";
import { type IFlowRow, withNodeParam } from "./flows-overview-model";

/** How many pages get named on the collapsed card before the rest become "+N". */
const PAGES_ON_FACE = 2;

function GradeShield({ row }: Readonly<{ row: IFlowRow }>) {
	return (
		<span className="relative grid size-9 shrink-0 place-items-center">
			<ShieldIcon
				className={cn(
					"absolute inset-0 size-9 opacity-25",
					BAND_TEXT[row.band],
				)}
				strokeWidth={1.5}
			/>
			<GradeBadge
				grade={row.grade}
				className="relative bg-transparent text-[13px] dark:bg-transparent"
			/>
		</span>
	);
}

function MetaLine({ row }: Readonly<{ row: IFlowRow }>) {
	const { t } = useTranslation("flow");
	const assessment = row.assessment;
	const unknownNodes = assessment
		? Math.max(0, assessment.nodeCount - assessment.knownNodes)
		: 0;
	const parts: { id: string; node: React.ReactNode }[] = [
		{
			id: "version",
			node: <span className="font-mono tabular-nums">{row.versionLabel}</span>,
		},
		{ id: "stage", node: row.board.stage },
		{
			id: "bindings",
			node: row.bindings.length ? (
				<span>
					{t("countBindings", {
						defaultValue_one: "1 binding",
						defaultValue_other: "{{count}} bindings",
						count: row.bindings.length,
					})}
				</span>
			) : (
				<span className="text-amber-600 dark:text-amber-400">
					{t("nothingBound", "nothing bound")}
				</span>
			),
		},
		{
			id: "nodes",
			node: (
				<span className="font-mono tabular-nums">
					{t("countNodes", {
						defaultValue_one: "{{count}} Node",
						defaultValue_other: "{{count}} Nodes",
						count: row.nodeTotal,
					})}
				</span>
			),
		},
		...(unknownNodes > 0
			? [
					{
						id: "unknown",
						node: (
							<span
								className="text-amber-600 dark:text-amber-400"
								title={t(
									"assessmentUnknownNodesExplanation",
									"These nodes do not declare what they do, so the checks cannot see what they do with data.",
								)}
							>
								{t("assessmentUnknownNodes", {
									defaultValue_one: "{{count}} unchecked",
									defaultValue_other: "{{count}} unchecked",
									count: unknownNodes,
								})}
							</span>
						),
					},
				]
			: []),
	];

	return (
		<div className="mt-2.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 px-3 text-[11px] text-muted-foreground">
			{parts.map((part, index) => (
				<span key={part.id} className="flex items-center gap-1.5">
					{index > 0 ? (
						<span aria-hidden className="text-muted-foreground/40">
							·
						</span>
					) : null}
					{part.node}
				</span>
			))}
		</div>
	);
}

function PageChip({
	page,
	route,
	href,
}: Readonly<{ page: PageListItem; route?: string; href?: string }>) {
	const { t } = useTranslation("flow");
	// The board lists the page but no copy of its content is reachable, so its name and
	// route are unknown too — saying so beats rendering a chip that opens onto nothing.
	const unavailable = page.unavailable === true;
	const content = (
		<>
			<FileTextIcon className="size-2.5 shrink-0 opacity-70" />
			<span className="truncate text-[10px] font-medium text-foreground/80">
				{page.name}
			</span>
			<span
				className={cn(
					"shrink-0 font-mono text-[9px]",
					route && !unavailable
						? "text-muted-foreground/70"
						: "text-amber-600 dark:text-amber-400",
				)}
			>
				{unavailable ? "unavailable" : (route ?? "no route")}
			</span>
		</>
	);
	const className = cn(
		"inline-flex min-w-0 max-w-[60%] items-center gap-1 rounded border px-1.5 py-0.5 transition-colors",
		route && !unavailable
			? "border-border/60 bg-muted/40 hover:border-border"
			: "border-dashed border-amber-500/50 bg-amber-500/5",
	);
	const title = unavailable
		? t(
				"nameThisPagesContentCouldNotBeLoadedOnThisDevice",
				"{{name}} — this page's content could not be loaded on this device",
				{ name: page.name },
			)
		: route
			? t("nameServedAtRoute", "{{name}} — served at {{route}}", {
					name: page.name,
					route,
				})
			: t(
					"nameNoRouteEventPointsAtThisPage",
					"{{name}} — no route event points at this page",
					{ name: page.name },
				);

	if (!href) {
		return (
			<span className={className} title={title}>
				{content}
			</span>
		);
	}
	return (
		<a
			className={className}
			href={href}
			title={title}
			onClick={(event) => event.stopPropagation()}
		>
			{content}
		</a>
	);
}

/**
 * Fixed height so a flow with no pages lines up with one that has two. Pages are
 * children of the board, so they are named here rather than counted.
 */
function PageRow({
	row,
	routeByPage,
	pageHref,
}: Readonly<{
	row: IFlowRow;
	routeByPage: Map<string, string>;
	pageHref?: (pageId: string, boardId: string) => string;
}>) {
	const { t } = useTranslation("flow");
	if (row.pages.length === 0) {
		return (
			<div className="mt-2 flex h-6 items-center px-3">
				<span className="text-[10px] italic text-muted-foreground/50">
					{t("noPagesConfigured", "No pages configured")}
				</span>
			</div>
		);
	}
	const shown = row.pages.slice(0, PAGES_ON_FACE);
	const rest = row.pages.length - shown.length;
	return (
		<div className="mt-2 flex h-6 items-center gap-1.5 overflow-hidden px-3">
			{shown.map((page) => (
				<PageChip
					key={page.pageId}
					page={page}
					route={routeByPage.get(page.pageId)}
					href={pageHref?.(page.pageId, page.boardId ?? row.board.id)}
				/>
			))}
			{rest > 0 ? (
				<span className="shrink-0 font-mono text-[10px] tabular-nums text-muted-foreground/60">{`+${rest}`}</span>
			) : null}
		</div>
	);
}

function FindingList({
	row,
	target,
}: Readonly<{ row: IFlowRow; target: IFindingNodeTarget }>) {
	const { t } = useTranslation("flow");
	return (
		<div className="flex flex-col gap-2">
			{row.findings.length === 0 ? (
				<p className="text-[11px] leading-relaxed text-muted-foreground">
					{t(
						"assessmentNoOpenFindings",
						"No open findings: nothing on this flow sends data where it should not go.",
					)}
				</p>
			) : (
				<ul className="flex flex-col gap-2">
					{row.findings.map((finding) => (
						<li key={finding.fingerprint}>
							<AssessmentFindingItem finding={finding} target={target} />
						</li>
					))}
				</ul>
			)}
			{row.accepted > 0 ? (
				<p className="text-[11px] text-muted-foreground">
					{t("assessmentAcceptedCount", {
						defaultValue_one:
							"{{count}} accepted finding no longer counts toward the grade.",
						defaultValue_other:
							"{{count}} accepted findings no longer count toward the grade.",
						count: row.accepted,
					})}
				</p>
			) : null}
		</div>
	);
}

function CompositionChips({ row }: Readonly<{ row: IFlowRow }>) {
	const { t } = useTranslation("flow");
	const chips: string[] = [
		t("countNodes", {
			defaultValue_one: "{{count}} Node",
			defaultValue_other: "{{count}} Nodes",
			count: row.nodeTotal,
		}),
		t("countConnections", {
			defaultValue_one: "{{count}} connection",
			defaultValue_other: "{{count}} connections",
			count: row.connections,
		}),
		t("countEntryPoints", {
			defaultValue_one: "1 entry point",
			defaultValue_other: "{{count}} entry points",
			count: row.entryPoints.length,
		}),
		[
			t("countVariables", {
				defaultValue_one: "{{count}} variable",
				defaultValue_other: "{{count}} variables",
				count: row.variables.total,
			}),
			row.variables.secret
				? t("countSecretVariables", {
						defaultValue_one: "{{count}} secret",
						defaultValue_other: "{{count}} secrets",
						count: row.variables.secret,
					})
				: null,
		]
			.filter(Boolean)
			.join(" · "),
	];
	if (row.layers.total > 0)
		chips.push(
			t("countLayers", {
				defaultValue_one: "{{count}} Layer",
				defaultValue_other: "{{count}} Layers",
				count: row.layers.total,
			}),
		);
	return (
		<div className="flex flex-wrap gap-1">
			{chips.map((chip) => (
				<span
					key={chip}
					className="inline-flex items-center gap-1 rounded border border-border/60 bg-muted/40 px-1.5 py-0.5 font-mono text-[10px] tabular-nums text-muted-foreground"
				>
					{chip}
				</span>
			))}
			{row.wasm.packageIds.map((packageId) => (
				<span
					key={packageId}
					className="inline-flex items-center gap-1 rounded border border-border/60 bg-muted/40 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
				>
					{packageId}
				</span>
			))}
			{row.wasm.permissions.map((permission) => (
				<span
					key={permission}
					className="inline-flex items-center gap-1 rounded border border-amber-500/40 bg-amber-500/5 px-1.5 py-0.5 font-mono text-[10px] text-amber-600 dark:text-amber-400"
				>
					{permission}
				</span>
			))}
		</div>
	);
}

function BlockTitle({
	children,
	note,
}: Readonly<{ children: string; note?: string }>) {
	return (
		<p className="flex items-baseline gap-2">
			<span className="text-[10px] font-semibold uppercase tracking-[0.1em] text-muted-foreground/70">
				{children}
			</span>
			{note ? (
				<span className="text-[10px] italic text-muted-foreground/50">
					{note}
				</span>
			) : null}
		</p>
	);
}

export interface FlowScoreCardProps {
	/** The app the board belongs to; with it a bot can be dropped on the card. */
	appId?: string;
	row: IFlowRow;
	expanded: boolean;
	highlighted: boolean;
	routeByPage: Map<string, string>;
	healthByEvent: Map<string, SurfaceRunHealth>;
	boardHref?: string;
	pageHref?: (pageId: string, boardId: string) => string;
	eventsHref?: string;
	onToggle: (boardId: string) => void;
	onOpenBoard: (boardId: string) => void;
	onDeleteBoard: (boardId: string) => Promise<void>;
	registerCard?: (boardId: string, element: HTMLDivElement | null) => void;
}

export function FlowScoreCard({
	appId,
	row,
	expanded,
	highlighted,
	routeByPage,
	healthByEvent,
	boardHref,
	pageHref,
	eventsHref,
	onToggle,
	onOpenBoard,
	onDeleteBoard,
	registerCard,
}: Readonly<FlowScoreCardProps>) {
	const { t } = useTranslation("flow");
	const openEditorLabel = t("openNameInEditor", "Open {{name}} in editor", {
		name: row.board.name,
	});
	const weakest = row.weakest ? dimensionLabel(row.weakest, t) : undefined;
	const weakestGrade = row.weakest
		? dimensionGrade(row.assessment, row.weakest)
		: undefined;
	const whyLabel =
		weakest && weakestGrade
			? t("whyValIsWorst", "Why {{val}} is {{worst}}", {
					val: weakest.toLowerCase(),
					worst: weakestGrade,
				})
			: undefined;
	const expanderLabel = expanded
		? t("hideDetail", "Hide detail")
		: (whyLabel ?? t("bindingsAndPages", "Bindings and pages"));
	const findingTarget = useMemo<IFindingNodeTarget>(
		() => ({
			nodeHref: boardHref
				? (nodeId) => withNodeParam(boardHref, nodeId)
				: undefined,
		}),
		[boardHref],
	);

	return (
		<Card
			ref={(element) => registerCard?.(row.board.id, element)}
			{...appDenProps({
				kind: "board",
				appId,
				id: row.board.id,
				label: row.board.name,
			})}
			className={cn(
				"relative gap-0 overflow-hidden border-border/60 bg-card/80 py-0 backdrop-blur-sm transition-colors duration-150 motion-reduce:transition-none",
				"dark:border-white/10 dark:bg-muted/40",
				"has-[[data-slot=flow-card-open]:hover]:border-primary/50 has-[[data-slot=flow-card-open]:hover:not(:active)]:bg-muted/60",
				"has-[[data-slot=flow-card-open]:active]:bg-muted",
				"has-[[data-slot=flow-card-open]:focus-visible]:ring-2 has-[[data-slot=flow-card-open]:focus-visible]:ring-ring has-[[data-slot=flow-card-open]:focus-visible]:ring-offset-2 has-[[data-slot=flow-card-open]:focus-visible]:ring-offset-background",
				highlighted && "ring-2 ring-primary/60",
			)}
		>
			<Collapsible open={expanded} className="[&_a]:relative [&_a]:z-20">
				<div className="flex items-start gap-2.5 px-3 pt-3">
					<GradeShield row={row} />
					<div className="min-w-0 flex-1">
						<button
							type="button"
							data-slot="flow-card-open"
							data-guide="flows-open-board"
							className="block w-full cursor-pointer truncate rounded-sm text-left text-sm font-semibold leading-tight underline-offset-4 after:absolute after:inset-0 after:z-10 after:content-[''] hover:underline focus-visible:outline-none"
							aria-label={openEditorLabel}
							title={openEditorLabel}
							data-href={boardHref}
							data-title={row.board.name}
							onClick={() => onOpenBoard(row.board.id)}
						>
							{row.board.name}
						</button>
						<p className="mt-0.5 truncate text-[11px] text-muted-foreground">
							{weakest ? (
								<>
									<span className={cn("font-medium", BAND_TEXT[row.band])}>
										{weakest}
									</span>{" "}
									{t("isItsWeakestOfSix", "is its weakest of six")}
								</>
							) : row.assessment ? (
								t("assessmentNoOpenFindingsShort", "No open findings")
							) : (
								t(
									"assessmentNotAssessedYet",
									"Not assessed yet. Flows are assessed when they are saved.",
								)
							)}
						</p>
					</div>
					<div className="flex shrink-0 items-center gap-0.5">
						<AlertDialog>
							<AlertDialogTrigger asChild>
								<Button
									variant="ghost"
									size="icon"
									className="relative z-20 size-7 text-muted-foreground hover:text-destructive"
									title={t("deleteName", "Delete {{name}}", {
										name: row.board.name,
									})}
								>
									<Trash2Icon className="size-3.5" />
									<span className="sr-only">
										{t("deleteName", "Delete {{name}}", {
											name: row.board.name,
										})}
									</span>
								</Button>
							</AlertDialogTrigger>
							<AlertDialogContent>
								<AlertDialogHeader>
									<AlertDialogTitle>
										Delete &ldquo;{row.board.name}&rdquo;?
									</AlertDialogTitle>
									<AlertDialogDescription>
										{t("thisRemovesTheFlowAndCountPagesInsideIt", {
											defaultValue_one:
												"This removes the Flow and the page inside it.",
											defaultValue_other:
												"This removes the Flow and the {{count}} pages inside it.",
											count: row.ownedPageCount,
										})}{" "}
										{row.bindings.length > 0
											? t("countBoundEventsWillStopFiring", {
													defaultValue_one:
														"One event bound to it will stop firing.",
													defaultValue_other:
														"{{count}} events bound to it will stop firing.",
													count: row.bindings.length,
												})
											: ""}{" "}
										{t("thisCannotBeUndone", "This cannot be undone.")}
									</AlertDialogDescription>
								</AlertDialogHeader>
								<AlertDialogFooter>
									<AlertDialogCancel>{t("cancel", "Cancel")}</AlertDialogCancel>
									<AlertDialogAction
										className="bg-destructive text-destructive-foreground hover:bg-destructive/90"
										onClick={() => {
											void onDeleteBoard(row.board.id);
										}}
									>
										{t("deleteFlow", "Delete flow")}
									</AlertDialogAction>
								</AlertDialogFooter>
							</AlertDialogContent>
						</AlertDialog>
					</div>
				</div>

				<DimensionGrades assessment={row.assessment} className="mt-3 px-3" />
				<MetaLine row={row} />
				<ProfileChips profile={row.assessment?.profile} className="mt-2 px-3" />
				<PageRow row={row} routeByPage={routeByPage} pageHref={pageHref} />

				<button
					type="button"
					aria-expanded={expanded}
					onClick={() => onToggle(row.board.id)}
					className="relative z-20 mt-2 flex w-full items-center gap-1.5 border-t border-border/50 bg-muted/20 px-3 py-2 text-[11px] text-muted-foreground transition-colors hover:bg-muted/40 hover:text-foreground"
				>
					{expanded ? (
						<ChevronDownIcon className="size-3.5 shrink-0" />
					) : (
						<ChevronRightIcon className="size-3.5 shrink-0" />
					)}
					<span className="truncate">{expanderLabel}</span>
					{!expanded && row.findings.length > 0 ? (
						<span className="ml-auto shrink-0 font-mono text-[10px] tabular-nums text-muted-foreground/60">
							{t("countFindings", {
								defaultValue_one: "1 finding",
								defaultValue_other: "{{count}} findings",
								count: row.findings.length,
							})}
						</span>
					) : null}
				</button>

				<CollapsibleContent className="relative z-20">
					<div className="flex flex-col gap-3.5 border-t border-border/50 bg-muted/10 px-3 py-3">
						{row.assessment ? (
							<div className="flex flex-col gap-2">
								<BlockTitle
									note={t(
										"assessmentWorstFindingSetsTheGrade",
										"The worst open finding sets the grade",
									)}
								>
									{whyLabel ?? t("assessmentFindings", "Findings")}
								</BlockTitle>
								<FindingList row={row} target={findingTarget} />
							</div>
						) : null}

						<div className="flex flex-col gap-2">
							<BlockTitle note={t("joinedFromEvents", "Joined from Events")}>
								{t("bindings", "Bindings")}
							</BlockTitle>
							<FlowCardBindings
								row={row}
								healthByEvent={healthByEvent}
								eventsHref={eventsHref}
							/>
						</div>

						<div className="flex flex-col gap-2">
							<BlockTitle note="owned by this flow">
								{t("entryPoints", "Entry points")}
							</BlockTitle>
							{row.entryPoints.length > 0 ? (
								<FlowCardEntryPoints row={row} />
							) : (
								<p className="text-[11px] text-muted-foreground">
									{t(
										"noNodeInThisFlowIsMarkedAsAStartSoARunHasNowhereToBegin",
										"No node in this flow is marked as a start, so a run has nowhere to begin.",
									)}
								</p>
							)}
						</div>

						<div className="flex flex-col gap-2">
							<BlockTitle>{t("composition", "Composition")}</BlockTitle>
							<CompositionChips row={row} />
						</div>
					</div>
				</CollapsibleContent>
			</Collapsible>
		</Card>
	);
}
