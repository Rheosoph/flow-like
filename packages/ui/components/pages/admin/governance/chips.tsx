"use client";

import { useTranslation } from "@flow-like/locales";
import type { ReactNode } from "react";
import { cn } from "../../../../lib/utils";
import type {
	GovAssessmentStatus,
	GovDutyStatus,
	GovProjectRow,
	GovRisk,
	GovSeverity,
	ModelApproval,
} from "./types";

export type GovTone = "blocking" | "action" | "ok" | "platform" | "muted";

export const TONE_CLASS: Record<GovTone, string> = {
	blocking: "bg-critical-bg text-critical",
	action: "bg-warning-bg text-warning",
	ok: "bg-good-bg text-good",
	platform: "bg-info-bg text-info",
	muted: "bg-muted text-muted-foreground",
};

export const SEVERITY_TONE: Record<GovSeverity, GovTone> = {
	blocking: "blocking",
	action: "action",
	upcoming: "muted",
};

export const SEVERITY_DOT: Record<GovSeverity, string> = {
	blocking: "bg-critical-solid",
	action: "bg-warning-solid",
	upcoming: "bg-unknown-solid",
};

/** Filled chip: a status. */
export function StatusChip({
	tone,
	children,
	className,
}: {
	tone: GovTone;
	children: ReactNode;
	className?: string;
}) {
	return (
		<span
			className={cn(
				"inline-flex h-[22px] items-center whitespace-nowrap rounded-full px-2 text-xs font-medium",
				TONE_CLASS[tone],
				className,
			)}
		>
			{children}
		</span>
	);
}

const RISK_CLASS: Record<GovRisk, string> = {
	prohibited: "border-critical text-critical",
	high: "border-critical-line text-critical",
	limited: "border-warning-line text-warning",
	minimal: "border-border text-foreground/80",
	not_assessed:
		"border-dashed border-muted-foreground/50 text-muted-foreground",
	no_ai: "border-border text-muted-foreground",
};

export function useRiskLabel() {
	const { t } = useTranslation("admin");
	return (risk: GovRisk) =>
		({
			prohibited: t("govRiskProhibited", "Prohibited"),
			high: t("govRiskHigh", "High-risk"),
			limited: t("govRiskLimited", "Limited"),
			minimal: t("govRiskMinimal", "Minimal"),
			not_assessed: t("govRiskNotAssessed", "Not assessed"),
			no_ai: t("govRiskNoAi", "No AI"),
		})[risk];
}

/** Outlined chip: a risk class. */
export function RiskChip({ risk }: { risk: GovRisk }) {
	const label = useRiskLabel();
	return (
		<span
			className={cn(
				"inline-flex h-[22px] items-center whitespace-nowrap rounded-full border bg-background px-2 text-xs font-medium",
				RISK_CLASS[risk],
			)}
		>
			{label(risk)}
		</span>
	);
}

export function ProjectStatusChip({ row }: { row: GovProjectRow }) {
	const { t } = useTranslation("admin");
	if (row.blocking > 0)
		return (
			<StatusChip tone="blocking">
				{t("govStatusBlocking", "{{count}} blocking", { count: row.blocking })}
			</StatusChip>
		);
	if (row.inReview)
		return (
			<StatusChip tone="action">
				{t("govStatusInReview", "In review")}
			</StatusChip>
		);
	if (row.actions > 0)
		return (
			<StatusChip tone="action">
				{t("govStatusToDo", "{{count}} to do", { count: row.actions })}
			</StatusChip>
		);
	return <StatusChip tone="ok">{t("govStatusOk", "OK")}</StatusChip>;
}

const APPROVAL_TONE: Record<ModelApproval, GovTone> = {
	approved: "ok",
	restricted: "action",
	blocked: "blocking",
	needs_review: "blocking",
};

export function useApprovalLabel() {
	const { t } = useTranslation("admin");
	return (approval: ModelApproval) =>
		({
			approved: t("govApprovalApproved", "Approved"),
			restricted: t("govApprovalRestricted", "Restricted"),
			blocked: t("govApprovalBlocked", "Blocked"),
			needs_review: t("govApprovalNeedsReview", "Needs review"),
		})[approval];
}

export function ApprovalChip({ approval }: { approval: ModelApproval }) {
	const label = useApprovalLabel();
	return (
		<StatusChip tone={APPROVAL_TONE[approval]}>{label(approval)}</StatusChip>
	);
}

const ASSESSMENT_TONE: Record<GovAssessmentStatus, GovTone> = {
	draft: "action",
	submitted: "action",
	approved: "ok",
	rejected: "blocking",
	blocked: "blocking",
};

export function useAssessmentStatusLabel() {
	const { t } = useTranslation("admin");
	return (status: GovAssessmentStatus) =>
		({
			draft: t("govAssessmentDraft", "Draft"),
			submitted: t("govAssessmentSubmitted", "In review"),
			approved: t("govAssessmentApproved", "Approved"),
			rejected: t("govAssessmentRejected", "Rejected"),
			blocked: t("govAssessmentBlocked", "Blocked"),
		})[status];
}

export function AssessmentStatusChip({
	status,
}: {
	status: GovAssessmentStatus | null;
}) {
	const { t } = useTranslation("admin");
	const label = useAssessmentStatusLabel();
	if (!status)
		return (
			<StatusChip tone="action">
				{t("govAssessmentMissing", "Missing")}
			</StatusChip>
		);
	return (
		<StatusChip tone={ASSESSMENT_TONE[status]}>{label(status)}</StatusChip>
	);
}

const DUTY_TONE: Record<GovDutyStatus, GovTone> = {
	todo: "action",
	done: "ok",
	platform: "platform",
	not_needed: "muted",
	untracked: "muted",
};

export function useDutyStatusLabel() {
	const { t } = useTranslation("admin");
	return (status: GovDutyStatus) =>
		({
			todo: t("govDutyTodo", "To do"),
			done: t("govDutyDone", "Done"),
			platform: t("govDutyPlatform", "Flow-Like"),
			not_needed: t("govDutyNotNeeded", "Not needed"),
			untracked: t("govDutyUntracked", "Not tracked here"),
		})[status];
}

export function DutyChip({ status }: { status: GovDutyStatus }) {
	const label = useDutyStatusLabel();
	return <StatusChip tone={DUTY_TONE[status]}>{label(status)}</StatusChip>;
}

/** Horizontal bar used for budget use and duty progress. */
export function MeterBar({
	percent,
	label,
	className,
}: {
	percent: number;
	label: string;
	className?: string;
}) {
	const clamped = Math.max(0, Math.min(percent, 100));
	const fill =
		percent > 100
			? "bg-critical-solid"
			: percent >= 80
				? "bg-warning-solid"
				: "bg-info-solid/60";
	return (
		<span
			role="img"
			aria-label={label}
			className={cn(
				"inline-block h-1.5 w-14 overflow-hidden rounded-full bg-muted align-middle",
				className,
			)}
		>
			<span
				className={cn("block h-full", fill)}
				style={{ width: `${clamped}%` }}
			/>
		</span>
	);
}
