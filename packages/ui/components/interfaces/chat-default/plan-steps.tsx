"use client";

import { useTranslation } from "@flow-like/locales";
import Check from "lucide-react/dist/esm/icons/check.js";
import ChevronDown from "lucide-react/dist/esm/icons/chevron-down.js";
import Circle from "lucide-react/dist/esm/icons/circle.js";
import DatabaseIcon from "lucide-react/dist/esm/icons/database.js";
import History from "lucide-react/dist/esm/icons/history.js";
import LayoutIcon from "lucide-react/dist/esm/icons/panels-top-left.js";
import AlertTriangle from "lucide-react/dist/esm/icons/triangle-alert.js";
import WorkflowIcon from "lucide-react/dist/esm/icons/workflow.js";
import {
	type ReactNode,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { formatDuration } from "../../../lib/date";
import { cn } from "../../../lib/utils";
import {
	Collapsible,
	CollapsibleContent,
	CollapsibleTrigger,
} from "../../ui/collapsible";
import {
	DetailsBody,
	DetailsToggle,
	DotList,
	ProgressRing,
	RailRow,
	StepNode,
} from "./activity-rail";
import {
	WhereMarks,
	WhereNames,
	collectWhere,
	hasPlaces,
} from "./activity-where";
import type { IBuildLaneDetail, IPlanStep } from "./chat-db";
import { ReasoningBody } from "./reasoning-viewer";
import { ResearchActivity, getResearchSteps } from "./research-activity";
import { StepTitle, ToolActivityRow, stepActivityTitle } from "./tool-activity";

interface PlanStepsProps {
	steps: IPlanStep[];
	currentStepId?: string;
	/**
	 * Whether the owning message is still streaming. Between agent tool rounds every step is
	 * momentarily settled, so step statuses alone cannot tell "done for good" from "next round
	 * pending" — without this the panel would snap shut and reopen once per round.
	 */
	loading?: boolean;
	/**
	 * Whether the owning turn is still generating, regardless of whether THIS group owns the
	 * active step. Inline groups only receive `loading` for the live segment (so finished groups
	 * don't spin at "Working…"), but every group must stay expanded until the turn ends —
	 * otherwise each one folds away the instant it settles and the run looks frozen mid-stream.
	 */
	turnActive?: boolean;
}

const VISIBLE_STEPS_COUNT = 4;

/** A step whose card asks the user to act; a live turn's group stays open for it. */
function needsUser(step: IPlanStep): boolean {
	return step.detail?.kind === "tool_activity" && !!step.detail.permission;
}

const LANE_META: Record<
	IBuildLaneDetail["lane"],
	{ label: string; Icon: typeof DatabaseIcon }
> = {
	data: { label: "Data", Icon: DatabaseIcon },
	page: { label: "Page", Icon: LayoutIcon },
	workflow: { label: "Workflow", Icon: WorkflowIcon },
};

interface IStepSummary {
	readonly total: number;
	readonly laneCount: number;
	readonly doneCount: number;
	readonly failedCount: number;
	readonly settledCount: number;
	readonly durationLabel: string | null;
}

function summariseSteps(steps: IPlanStep[]): IStepSummary {
	let doneCount = 0;
	let failedCount = 0;
	// Same unit as step.startTime/endTime; formatDuration wants microseconds,
	// which is why the existing rows multiply by 1000 too.
	let elapsedMs = 0;
	const lanes = new Set<string>();

	for (const step of steps) {
		if (step.status === "done") doneCount += 1;
		if (step.status === "failed") failedCount += 1;
		if (step.detail?.kind === "build_lane") lanes.add(step.detail.lane);
		if (step.startTime && step.endTime) {
			elapsedMs += Math.max(0, step.endTime - step.startTime);
		}
	}

	return {
		total: steps.length,
		laneCount: lanes.size,
		doneCount,
		failedCount,
		settledCount: doneCount + failedCount,
		durationLabel: elapsedMs > 0 ? formatDuration(elapsedMs * 1000) : null,
	};
}

function stepDuration(step: IPlanStep): string | null {
	return step.startTime && step.endTime
		? formatDuration((step.endTime - step.startTime) * 1000)
		: null;
}

function SummaryMeta({ children }: Readonly<{ children: ReactNode }>) {
	if (!children) return null;
	return (
		<span className="ml-2 font-mono text-[11.5px] tabular-nums text-muted-foreground/70">
			{children}
		</span>
	);
}

/** While the run works: its progress, the step it is on and how far it has got. */
function RunningSummary({
	steps,
	summary,
	activeStep,
}: Readonly<{
	steps: IPlanStep[];
	summary: IStepSummary;
	activeStep?: IPlanStep;
}>) {
	const { t } = useTranslation("chat");
	const solo = steps.length === 1 ? steps[0] : undefined;
	const focus = solo ?? activeStep;
	return (
		<>
			<ProgressRing value={summary.settledCount} total={summary.total} />
			<span className="min-w-0 flex-1 truncate">
				<span className="font-medium text-foreground">
					{focus
						? stepActivityTitle(focus, t)
						: t("toolActivity.workingEllipsis", "Working…")}
				</span>
				{!solo && (
					<SummaryMeta>
						{[`${summary.settledCount}/${summary.total}`, summary.durationLabel]
							.filter(Boolean)
							.join(" · ")}
					</SummaryMeta>
				)}
			</span>
		</>
	);
}

/**
 * The one line a settled run folds to: where it went (apps, bots, sites), then how much it did.
 * A group of one is named after its step; "1 step" adds nothing to its title.
 */
function SettledSummary({
	steps,
	summary,
}: Readonly<{ steps: IPlanStep[]; summary: IStepSummary }>) {
	const { t } = useTranslation("chat");
	const where = collectWhere(steps);
	const places = hasPlaces(where);
	const solo = steps.length === 1 ? steps[0] : undefined;
	const stepCount = t("countSteps", "{{count}} step", { count: summary.total });
	const lanes =
		summary.laneCount > 1
			? t("toolActivity.acrossLanes", {
					count: summary.laneCount,
					defaultValue_one: "across {{count}} lane",
					defaultValue_other: "across {{count}} lanes",
				})
			: null;
	const notCompleted =
		summary.failedCount > 0
			? t("toolActivity.notCompleted", {
					count: summary.failedCount,
					defaultValue_one: "{{count}} not completed",
					defaultValue_other: "{{count}} not completed",
				})
			: null;

	let label: ReactNode;
	let meta: string | null = summary.durationLabel;
	if (solo) {
		label = (
			<>
				{stepActivityTitle(solo, t)}
				{places && (
					<span className="text-muted-foreground">
						{" · "}
						<WhereNames where={where} />
					</span>
				)}
				{notCompleted && ` · ${notCompleted}`}
			</>
		);
	} else if (places) {
		label = (
			<>
				<WhereNames where={where} />
				{notCompleted && ` · ${notCompleted}`}
			</>
		);
		meta = [stepCount, lanes, summary.durationLabel]
			.filter(Boolean)
			.join(" · ");
	} else {
		label = [stepCount, lanes, notCompleted].filter(Boolean).join(" · ");
	}

	return (
		<>
			<WhereMarks where={where} />
			<span className="min-w-0 flex-1 truncate">
				<span className="text-foreground/75 group-hover:text-foreground">
					{label}
				</span>
				<SummaryMeta>{meta}</SummaryMeta>
			</span>
		</>
	);
}

const ACTIVITY_TRIGGER_CLASS =
	"group flex w-full items-center gap-2.5 rounded-md py-1 pl-0.5 text-left text-[13px] leading-5 text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-primary/40 focus-visible:ring-offset-0";

/**
 * A lone step without structured detail IS the group: its title becomes the header and its text
 * the body. Rendering it as a row under a header repeats the title and the spinner — a single
 * "Thinking" step otherwise showed up three times over.
 */
function soloPlainStep(steps: IPlanStep[]): IPlanStep | undefined {
	const [only] = steps;
	return steps.length === 1 && !only.detail ? only : undefined;
}

function hasStepBody(step: IPlanStep): boolean {
	return Boolean(step.description?.trim() || step.reasoning?.trim());
}

function SoloStepBody({ step }: { step: IPlanStep }) {
	return (
		<div className="pt-1 pb-1 pl-7">
			{step.description && (
				<p className="text-[12.5px] leading-5 text-muted-foreground">
					{step.description}
				</p>
			)}
			{step.reasoning && <ReasoningBody reasoning={step.reasoning} compact />}
		</div>
	);
}

function StepGroupTrigger({
	steps,
	running,
	open,
	activeStep,
	expandable = true,
}: {
	steps: IPlanStep[];
	running: boolean;
	open: boolean;
	activeStep?: IPlanStep;
	expandable?: boolean;
}) {
	const summary = summariseSteps(steps);
	return (
		<CollapsibleTrigger className={ACTIVITY_TRIGGER_CLASS}>
			{running ? (
				<RunningSummary
					steps={steps}
					summary={summary}
					activeStep={activeStep}
				/>
			) : (
				<SettledSummary steps={steps} summary={summary} />
			)}
			{expandable && (
				<ChevronDown
					className={cn(
						"size-3.5 shrink-0 opacity-60 transition-transform",
						open ? "rotate-180" : "",
					)}
				/>
			)}
		</CollapsibleTrigger>
	);
}

/**
 * One concurrent branch of a build, rendered as a block rather than a row.
 *
 * The lanes run at the same time, so this is the piece that makes the parallelism legible: each
 * lane shows what it is building, how far its segments have got, and any function it handed back
 * for the user to implement. A gap the user is never shown is a workflow they think is finished.
 */
function BuildLaneRow({
	step,
	detail,
}: {
	step: IPlanStep;
	detail: IBuildLaneDetail;
}) {
	const { t } = useTranslation("chat");
	const { label, Icon } = LANE_META[detail.lane];
	const total = detail.segmentsTotal ?? detail.segments?.length ?? 0;
	const applied =
		detail.segmentsApplied ??
		detail.segments?.filter((segment) => segment.applied).length ??
		0;
	const showSegments = (detail.segments?.length ?? 0) > 1;
	const progress = [
		total > 1 ? `${applied}/${total}` : null,
		detail.earnedMinutes ? `+${detail.earnedMinutes}m` : null,
	]
		.filter(Boolean)
		.join(" · ");

	return (
		<RailRow
			node={
				<StepNode status={step.status} attention={Boolean(detail.gaps?.length)}>
					<Icon aria-hidden="true" />
				</StepNode>
			}
			aside={progress || undefined}
		>
			<StepTitle
				step={step}
				title={t(`toolActivity.lane.${detail.lane}`, { defaultValue: label })}
			/>
			<DotList>
				{detail.target && (
					<span key="target" className="min-w-0 max-w-full truncate">
						{detail.target}
					</span>
				)}
			</DotList>
			{showSegments && (
				<ul className="mt-1 grid gap-0.5">
					{detail.segments?.map((segment) => (
						<li
							key={segment.id}
							className="flex min-w-0 items-center gap-1.5 text-[12.5px] text-muted-foreground"
						>
							{segment.applied ? (
								<Check className="size-3 shrink-0" aria-hidden="true" />
							) : (
								<Circle
									className="size-3 shrink-0 opacity-50"
									aria-hidden="true"
								/>
							)}
							<span
								className={cn("truncate", !segment.applied && "opacity-70")}
							>
								{segment.title}
							</span>
						</li>
					))}
				</ul>
			)}
			{detail.gaps?.length ? (
				<div className="mt-1.5 rounded-md bg-primary/5 px-2.5 py-1.5">
					<div className="flex items-center gap-1.5">
						<AlertTriangle
							className="size-3 shrink-0 text-primary"
							aria-hidden="true"
						/>
						<span className="text-[12.5px] font-medium text-foreground/85">
							{t("countFunctionsNeedYourLogic", {
								defaultValue_one: "1 function needs your logic",
								defaultValue_other: "{{count}} functions need your logic",
								count: detail.gaps.length,
							})}
						</span>
					</div>
					<ul className="mt-0.5 grid gap-0.5">
						{detail.gaps.map((gap) => (
							<li
								key={`${gap.function ?? ""}:${gap.detail}`}
								className="min-w-0 text-[12.5px] text-muted-foreground"
							>
								{gap.function && (
									<span className="font-mono text-[11.5px] text-foreground/80">
										{gap.function}
									</span>
								)}
								{gap.function && gap.detail ? ": " : ""}
								{gap.detail}
							</li>
						))}
					</ul>
				</div>
			) : null}
		</RailRow>
	);
}

function ActivityRows({
	steps,
	expandedSteps,
	onToggle,
}: {
	steps: IPlanStep[];
	expandedSteps: Set<string>;
	onToggle: (id: string) => void;
}) {
	const research = getResearchSteps(steps);
	const researchIds = new Set(research.map((step) => step.id));
	return steps.map((step) => {
		if (researchIds.has(step.id)) {
			return step.id === research[0].id ? (
				<ResearchActivity key={step.id} steps={research} />
			) : null;
		}
		return (
			<StepRow
				key={step.id}
				step={step}
				isExpanded={expandedSteps.has(step.id)}
				onToggle={onToggle}
			/>
		);
	});
}

function StepRow({
	step,
	isExpanded,
	onToggle,
}: {
	step: IPlanStep;
	isExpanded: boolean;
	onToggle: (stepId: string) => void;
}) {
	if (step.detail?.kind === "build_lane") {
		return <BuildLaneRow step={step} detail={step.detail} />;
	}
	if (step.detail?.kind === "tool_activity") {
		return (
			<ToolActivityRow
				step={step}
				detail={step.detail}
				isExpanded={isExpanded}
				onToggle={onToggle}
				duration={stepDuration(step)}
			/>
		);
	}
	return (
		<PlainStepRow step={step} isExpanded={isExpanded} onToggle={onToggle} />
	);
}

function PlainStepRow({
	step,
	isExpanded,
	onToggle,
}: {
	step: IPlanStep;
	isExpanded: boolean;
	onToggle: (stepId: string) => void;
}) {
	const { t } = useTranslation("chat");
	const reasoningId = useId();
	const hasReasoning = Boolean(step.reasoning?.trim());
	return (
		<RailRow
			node={
				<StepNode status={step.status}>
					<span className="size-1 rounded-full bg-current" />
				</StepNode>
			}
			aside={stepDuration(step)}
		>
			<StepTitle step={step} title={stepActivityTitle(step, t)} />
			<DotList>
				{step.description && (
					<span key="description" className="min-w-0 max-w-full truncate">
						{step.description}
					</span>
				)}
				{hasReasoning && (
					<DetailsToggle
						key="details"
						controls={reasoningId}
						expanded={isExpanded}
						onToggle={() => onToggle(step.id)}
					/>
				)}
			</DotList>
			{isExpanded && hasReasoning && (
				<DetailsBody id={reasoningId} reasoning={step.reasoning ?? ""} />
			)}
		</RailRow>
	);
}

function EarlierStepsToggle({
	count,
	shown,
	onToggle,
}: Readonly<{ count: number; shown: boolean; onToggle: () => void }>) {
	const { t } = useTranslation("chat");
	return (
		<RailRow
			node={
				<span className="flex size-5 items-center justify-center rounded-full bg-background text-muted-foreground/70 ring-1 ring-border">
					<History className="size-2.75" aria-hidden="true" />
				</span>
			}
		>
			<button
				type="button"
				onClick={onToggle}
				aria-expanded={shown}
				className="inline-flex items-center gap-1 rounded text-[12.5px] text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-primary/40"
			>
				{shown
					? t("toolActivity.hideEarlier", {
							defaultValue_one: "Hide {{count}} earlier step",
							defaultValue_other: "Hide {{count}} earlier steps",
							count,
						})
					: t("toolActivity.showEarlier", {
							defaultValue_one: "Show {{count}} earlier step",
							defaultValue_other: "Show {{count}} earlier steps",
							count,
						})}
				<ChevronDown
					className={cn("size-3 transition-transform", shown && "rotate-180")}
					aria-hidden="true"
				/>
			</button>
		</RailRow>
	);
}

const ROWS_CLASS = "pt-2.5 pb-1";

/** Above this size an inline group stops showing bare rows and reuses the collapsible timeline. */
const INLINE_GROUP_COLLAPSE_THRESHOLD = 5;

/**
 * A run of actions rendered INLINE between the text segments they interrupted (steps carrying a
 * `content_offset` anchor). Small groups show their rows directly — one websearch reads as one
 * nicely rendered row in the reply's flow; large fan-outs fall back to the collapsible timeline.
 */
export function InlineStepGroup({
	steps,
	currentStepId,
	loading,
	turnActive,
}: PlanStepsProps) {
	const [expandedSteps, setExpandedSteps] = useState<Set<string>>(new Set());

	// Open for as long as the turn is generating — not merely while this group owns
	// the active step — then fold to its summary line so the finished answer reads
	// as prose rather than as a log.
	const isLive =
		Boolean(loading) ||
		Boolean(turnActive) ||
		steps.some((s) => s.status === "progress" || s.status === "planned");
	const [open, setOpen] = useState(isLive);
	const wasLiveRef = useRef(isLive);
	const asksUser = steps.some(needsUser);
	useEffect(() => {
		if (wasLiveRef.current && !isLive && !asksUser) setOpen(false);
		if (!wasLiveRef.current && isLive) setOpen(true);
		wasLiveRef.current = isLive;
	}, [isLive, asksUser]);

	useEffect(() => {
		if (!currentStepId) return;
		setExpandedSteps((prev) => {
			if (prev.has(currentStepId)) return prev;
			const next = new Set(prev);
			next.add(currentStepId);
			return next;
		});
	}, [currentStepId]);

	if (steps.length === 0) return null;
	if (steps.length > INLINE_GROUP_COLLAPSE_THRESHOLD) {
		return (
			<PlanSteps
				steps={steps}
				currentStepId={currentStepId}
				loading={loading}
				turnActive={turnActive}
			/>
		);
	}

	const toggleStep = (stepId: string) => {
		setExpandedSteps((prev) => {
			const next = new Set(prev);
			if (next.has(stepId)) next.delete(stepId);
			else next.add(stepId);
			return next;
		});
	};

	const running =
		Boolean(loading) ||
		steps.some((s) => s.status === "progress" || s.status === "planned");
	const activeStep = currentStepId
		? steps.find((s) => s.id === currentStepId)
		: undefined;
	const solo = soloPlainStep(steps);

	return (
		<Collapsible
			open={open}
			onOpenChange={setOpen}
			className="my-3"
			data-fl-plan-group
			style={{ maxWidth: "var(--fl-chat-measure, 38rem)" }}
		>
			<StepGroupTrigger
				steps={steps}
				running={running}
				open={open}
				activeStep={activeStep}
				expandable={!solo || hasStepBody(solo)}
			/>
			<CollapsibleContent>
				{solo ? (
					<SoloStepBody step={solo} />
				) : (
					<div className={ROWS_CLASS}>
						<ActivityRows
							steps={steps}
							expandedSteps={expandedSteps}
							onToggle={toggleStep}
						/>
					</div>
				)}
			</CollapsibleContent>
		</Collapsible>
	);
}

/**
 * Compact tool/step activity timeline for a chat message. Expanded while the agent is working;
 * collapses to a one-line summary once every step has settled.
 */
export function PlanSteps({
	steps,
	currentStepId,
	loading,
	turnActive,
}: PlanStepsProps) {
	const [expandedSteps, setExpandedSteps] = useState<Set<string>>(
		new Set(currentStepId ? [currentStepId] : []),
	);
	const [showOlderSteps, setShowOlderSteps] = useState(false);

	const allSettled =
		steps.length > 0 &&
		steps.every((s) => s.status === "done" || s.status === "failed");
	const running = Boolean(loading) || Boolean(turnActive) || !allSettled;
	// A build that handed functions back for the user to implement must not fold itself away on
	// success: an unread gap is a workflow the user believes is finished.
	const hasGaps = steps.some(
		(s) => s.detail?.kind === "build_lane" && (s.detail.gaps?.length ?? 0) > 0,
	);

	// Expanded while running; auto-collapse once everything settles. A failed tool attempt is
	// activity detail, not proof that the response failed, so only actionable build gaps stay open.
	// Messages loaded from history (settled from the start) begin collapsed for the same reason.
	const [open, setOpen] = useState(running || hasGaps);
	const wasRunningRef = useRef(running);
	const asksUser = steps.some(needsUser);
	useEffect(() => {
		if (wasRunningRef.current && !running && !hasGaps && !asksUser) {
			setOpen(false);
		}
		if (!wasRunningRef.current && running) {
			setOpen(true);
		}
		wasRunningRef.current = running;
	}, [running, hasGaps, asksUser]);

	useEffect(() => {
		if (currentStepId) {
			setExpandedSteps((prev) => {
				if (prev.has(currentStepId)) return prev;
				const next = new Set(prev);
				next.add(currentStepId);
				return next;
			});
		}
	}, [currentStepId]);

	const { visibleSteps, olderSteps } = useMemo(() => {
		if (steps.length <= VISIBLE_STEPS_COUNT) {
			return { visibleSteps: steps, olderSteps: [] as IPlanStep[] };
		}
		// Keep the build lanes and complete research trail visible as more tool calls arrive.
		const researchIds = new Set(getResearchSteps(steps).map((step) => step.id));
		const pinned = (step: IPlanStep) =>
			step.detail?.kind === "build_lane" ||
			researchIds.has(step.id) ||
			needsUser(step);
		const rest = steps.filter((step) => !pinned(step));
		if (rest.length === steps.length) {
			const cutoff = steps.length - VISIBLE_STEPS_COUNT;
			return {
				visibleSteps: steps.slice(cutoff),
				olderSteps: steps.slice(0, cutoff),
			};
		}
		const restCutoff = Math.max(0, rest.length - VISIBLE_STEPS_COUNT);
		const recentIds = new Set(rest.slice(restCutoff).map((step) => step.id));
		return {
			visibleSteps: steps.filter(
				(step) => pinned(step) || recentIds.has(step.id),
			),
			olderSteps: rest.slice(0, restCutoff),
		};
	}, [steps]);

	if (!steps || steps.length === 0) return null;

	const toggleStep = (stepId: string) => {
		setExpandedSteps((prev) => {
			const next = new Set(prev);
			if (next.has(stepId)) next.delete(stepId);
			else next.add(stepId);
			return next;
		});
	};

	const activeStep = currentStepId
		? steps.find((s) => s.id === currentStepId)
		: undefined;
	const solo = soloPlainStep(steps);

	return (
		<Collapsible
			open={open}
			onOpenChange={setOpen}
			className="my-3"
			data-fl-plan-group
			style={{ maxWidth: "var(--fl-chat-measure, 38rem)" }}
		>
			<StepGroupTrigger
				steps={steps}
				running={running}
				open={open}
				activeStep={activeStep}
				expandable={!solo || hasStepBody(solo)}
			/>
			<CollapsibleContent>
				{solo ? (
					<SoloStepBody step={solo} />
				) : (
					<div className={ROWS_CLASS}>
						{olderSteps.length > 0 && (
							<EarlierStepsToggle
								count={olderSteps.length}
								shown={showOlderSteps}
								onToggle={() => setShowOlderSteps((show) => !show)}
							/>
						)}
						{showOlderSteps &&
							olderSteps.map((step) => (
								<StepRow
									key={step.id}
									step={step}
									isExpanded={expandedSteps.has(step.id)}
									onToggle={toggleStep}
								/>
							))}
						<ActivityRows
							steps={visibleSteps}
							expandedSteps={expandedSteps}
							onToggle={toggleStep}
						/>
					</div>
				)}
			</CollapsibleContent>
		</Collapsible>
	);
}
