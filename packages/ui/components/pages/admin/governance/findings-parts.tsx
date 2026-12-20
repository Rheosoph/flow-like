"use client";

import { useTranslation } from "@flow-like/locales";
import { useCallback } from "react";
import { useInvoke } from "../../../../hooks/use-invoke";
import type {
	IAssessmentCounts,
	IAssessmentGrade,
	IAssessmentSeverity,
} from "../../../../lib/board-assessment";
import { GlobalPermission } from "../../../../lib/permission/global-permission";
import { cn } from "../../../../lib/utils";
import { useBackend } from "../../../../state/backend-state";
import { type GovTone, StatusChip, TONE_CLASS } from "./chips";
import { useFindingsCopy } from "./findings-copy";

/** Reviewers with WritePublishing decide on findings, as on reviews and models. */
export function useCanDecide() {
	const { userState } = useBackend();
	const info = useInvoke(userState.getInfo, userState, []);
	return (
		info.isSuccess &&
		new GlobalPermission(info.data?.permission ?? 0).hasPermission(
			GlobalPermission.WritePublishing,
		)
	);
}

/** Blocking findings stop publishing and high ones raise an action, so only D and F warn. */
const GRADE_TONE: Record<IAssessmentGrade, GovTone> = {
	A: "ok",
	B: "ok",
	C: "muted",
	D: "action",
	F: "blocking",
};

const FINDING_SEVERITY_TONE: Record<IAssessmentSeverity, GovTone> = {
	blocking: "blocking",
	high: "action",
	medium: "muted",
	low: "muted",
};

export function GradeChip({
	grade,
	className,
}: {
	grade: IAssessmentGrade;
	className?: string;
}) {
	const { t } = useTranslation("admin");
	const label = t("govFindingGrade", "Grade {{grade}}", { grade });
	return (
		<span
			role="img"
			aria-label={label}
			title={label}
			className={cn(
				"inline-flex size-5.5 flex-none items-center justify-center rounded-md text-xs font-semibold",
				TONE_CLASS[GRADE_TONE[grade]],
				className,
			)}
		>
			{grade}
		</span>
	);
}

export function FindingSeverityChip({
	severity,
}: {
	severity: IAssessmentSeverity;
}) {
	const copy = useFindingsCopy();
	return (
		<StatusChip tone={FINDING_SEVERITY_TONE[severity]} className="shrink-0">
			{copy.severity(severity)}
		</StatusChip>
	);
}

export function openCount(counts: IAssessmentCounts) {
	return counts.blocking + counts.high + counts.medium + counts.low;
}

/** "1 blocking · 2 high", or a note that nothing is open. */
export function useCountsText() {
	const { t } = useTranslation("admin");
	return useCallback(
		(counts: IAssessmentCounts) => {
			const parts = [
				counts.blocking > 0
					? t("govFindingCountBlocking", "{{count}} blocking", {
							count: counts.blocking,
						})
					: null,
				counts.high > 0
					? t("govFindingCountHigh", "{{count}} high", { count: counts.high })
					: null,
				counts.medium > 0
					? t("govFindingCountMedium", "{{count}} medium", {
							count: counts.medium,
						})
					: null,
				counts.low > 0
					? t("govFindingCountLow", "{{count}} low", { count: counts.low })
					: null,
			].filter((part): part is string => part !== null);
			return parts.length > 0
				? parts.join(" · ")
				: t("govFindingNoneOpen", "No open findings");
		},
		[t],
	);
}
