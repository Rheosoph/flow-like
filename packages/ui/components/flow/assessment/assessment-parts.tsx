"use client";

import { useTranslation } from "@flow-like/locales";
import {
	BotIcon,
	BrainCircuitIcon,
	CircleAlertIcon,
	CloudIcon,
	InfoIcon,
	type LucideIcon,
	OctagonXIcon,
	ShieldQuestionIcon,
	TriangleAlertIcon,
	UserRoundIcon,
} from "lucide-react";
import { type ReactNode, memo } from "react";
import {
	ASSESSMENT_DIMENSIONS,
	type IAssessmentFinding,
	type IAssessmentGrade,
	type IAssessmentProfile,
	type IAssessmentSeverity,
	type IBoardAssessment,
} from "../../../lib/board-assessment";
import {
	type IProfileFlag,
	describeSource,
	dimensionGrade,
	dimensionLabel,
	explainFinding,
	gradeBand,
	profileFlagLabel,
	profileFlags,
	ruleTitle,
	severityLabel,
	weakestDimension,
} from "../../../lib/board-assessment-view";
import { cn } from "../../../lib/utils";
import {
	BAND_TEXT,
	BAND_TINT,
	DIMENSION_SHORT,
	SEVERITY_TEXT,
} from "./assessment-tokens";

const SEVERITY_ICONS: Record<IAssessmentSeverity, LucideIcon> = {
	blocking: OctagonXIcon,
	high: CircleAlertIcon,
	medium: TriangleAlertIcon,
	low: InfoIcon,
};

const PROFILE_ICONS: Record<IProfileFlag, LucideIcon> = {
	usesAi: BrainCircuitIcon,
	externalModels: CloudIcon,
	personalData: UserRoundIcon,
	untrustedInput: ShieldQuestionIcon,
	actsAutonomously: BotIcon,
};

export const AssessmentSeverityIcon = memo(function AssessmentSeverityIcon({
	severity,
	className,
}: Readonly<{ severity: IAssessmentSeverity; className?: string }>) {
	const Icon = SEVERITY_ICONS[severity] ?? InfoIcon;
	return (
		<Icon aria-hidden className={cn(SEVERITY_TEXT[severity], className)} />
	);
});

export const GradeBadge = memo(function GradeBadge({
	grade,
	className,
	title,
}: Readonly<{
	grade: IAssessmentGrade | undefined;
	className?: string;
	title?: string;
}>) {
	const band = gradeBand(grade);
	return (
		<span
			title={title}
			className={cn(
				"grid shrink-0 place-items-center rounded-md font-mono font-bold tabular-nums",
				BAND_TINT[band],
				BAND_TEXT[band],
				className ?? "size-7 text-sm",
			)}
		>
			{grade ?? "–"}
		</span>
	);
});

/** Six dimensions as one row so the grades read as a shape. The weakest cell is tinted. */
export const DimensionGrades = memo(function DimensionGrades({
	assessment,
	className,
}: Readonly<{ assessment: IBoardAssessment | undefined; className?: string }>) {
	const { t } = useTranslation("flow");
	const weakest = weakestDimension(assessment);
	return (
		<div className={cn("grid grid-cols-6 gap-1", className)}>
			{ASSESSMENT_DIMENSIONS.map((dimension) => {
				const grade = dimensionGrade(assessment, dimension);
				const band = gradeBand(grade);
				const label = dimensionLabel(dimension, t);
				return (
					<div
						key={dimension}
						title={`${label}: ${grade ?? t("assessmentBandUnassessed", "Not assessed")}`}
						className={cn(
							"rounded-md px-1 pb-1 pt-1.5 text-center",
							weakest === dimension && BAND_TINT[band],
						)}
					>
						<span
							className={cn(
								"block font-mono text-[13px] font-semibold leading-none",
								BAND_TEXT[band],
							)}
						>
							{grade ?? "—"}
						</span>
						<span className="mt-1 block text-[9px] font-medium uppercase tracking-wider text-muted-foreground/70">
							{DIMENSION_SHORT[dimension]}
						</span>
					</div>
				);
			})}
		</div>
	);
});

/** What the board is. Neutral on purpose: the profile is never graded. */
export const ProfileChips = memo(function ProfileChips({
	profile,
	className,
}: Readonly<{ profile: IAssessmentProfile | undefined; className?: string }>) {
	const { t } = useTranslation("flow");
	const flags = profileFlags(profile);
	if (flags.length === 0) return null;
	return (
		<div className={cn("flex flex-wrap gap-1", className)}>
			{flags.map((flag) => {
				const Icon = PROFILE_ICONS[flag];
				return (
					<span
						key={flag}
						className="inline-flex items-center gap-1 rounded border border-border/60 bg-muted/40 px-1.5 py-0.5 text-[10px] leading-none text-muted-foreground"
					>
						<Icon aria-hidden className="size-3 shrink-0" />
						{profileFlagLabel(flag, t)}
					</span>
				);
			})}
		</div>
	);
});

export interface IFindingNodeTarget {
	/** Display name of a node on the board; the overview has no graph and passes nothing. */
	nodeLabel?: (nodeId: string) => string | undefined;
	/** The editor focuses the node in place. */
	onSelectNode?: (nodeId: string) => void;
	/** The overview links into the editor. */
	nodeHref?: (nodeId: string) => string | undefined;
}

function NodeTarget({
	nodeId,
	children,
	target,
	className,
}: Readonly<{
	nodeId: string;
	children: ReactNode;
	target: IFindingNodeTarget;
	className: string;
}>) {
	const href = target.nodeHref?.(nodeId);
	if (href) {
		return (
			<a
				href={href}
				className={cn(className, "hover:underline")}
				onClick={(event) => event.stopPropagation()}
			>
				{children}
			</a>
		);
	}
	if (target.onSelectNode) {
		const select = target.onSelectNode;
		return (
			<button
				type="button"
				className={cn(className, "hover:underline")}
				onClick={(event) => {
					event.stopPropagation();
					select(nodeId);
				}}
			>
				{children}
			</button>
		);
	}
	return <span className={className}>{children}</span>;
}

function uniqueSources(finding: IAssessmentFinding) {
	const seen = new Set<string>();
	return (finding.sources ?? []).filter((entry) => {
		const key = `${entry.nodeId}:${JSON.stringify(entry.source)}`;
		if (seen.has(key)) return false;
		seen.add(key);
		return true;
	});
}

/** Rule title, a plain explanation, the node it sits on and where its data came from. */
export const AssessmentFindingItem = memo(function AssessmentFindingItem({
	finding,
	target,
}: Readonly<{ finding: IAssessmentFinding; target: IFindingNodeTarget }>) {
	const { t } = useTranslation("flow");
	const explanation = explainFinding(finding, t);
	const sources = uniqueSources(finding);
	const nodeName = finding.node
		? (target.nodeLabel?.(finding.node.nodeId) ??
			(finding.node.friendlyName || finding.node.nodeName))
		: undefined;
	return (
		<div className="flex items-start gap-2 text-[11px]">
			<AssessmentSeverityIcon
				severity={finding.severity}
				className="mt-0.5 size-3.5 shrink-0"
			/>
			<div className="flex min-w-0 flex-1 flex-col gap-0.5">
				<p className="flex min-w-0 items-baseline gap-1.5">
					<span className="truncate font-medium text-foreground/90">
						{ruleTitle(finding.rule, t)}
					</span>
					<span className="ml-auto shrink-0 text-[10px] text-muted-foreground">
						{`${dimensionLabel(finding.dimension, t)} · ${severityLabel(finding.severity, t)}`}
					</span>
				</p>
				{explanation ? (
					<p className="leading-snug text-muted-foreground">{explanation}</p>
				) : null}
				{finding.node || sources.length > 0 ? (
					<div className="mt-0.5 flex flex-wrap items-center gap-1">
						{finding.node && nodeName ? (
							<NodeTarget
								nodeId={finding.node.nodeId}
								target={target}
								className="inline-flex max-w-full items-center truncate rounded border border-border/60 bg-muted/40 px-1.5 py-0.5 text-[10px] font-medium text-foreground/80"
							>
								{nodeName}
							</NodeTarget>
						) : null}
						{sources.map((entry) => {
							const name = target.nodeLabel?.(entry.nodeId);
							const label = describeSource(entry.source, t);
							return (
								<NodeTarget
									key={`${entry.nodeId}:${JSON.stringify(entry.source)}`}
									nodeId={entry.nodeId}
									target={target}
									className="inline-flex max-w-full items-center truncate rounded border border-dashed border-border/60 px-1.5 py-0.5 text-[10px] text-muted-foreground"
								>
									{name
										? t("assessmentSourceFrom", "{{source}} from {{node}}", {
												source: label,
												node: name,
											})
										: label}
								</NodeTarget>
							);
						})}
					</div>
				) : null}
			</div>
		</div>
	);
});
