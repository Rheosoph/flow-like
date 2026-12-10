"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
import { useCallback } from "react";
import { formatRelativeTime } from "../../../../lib/date";
import { cn } from "../../../../lib/utils";
import { Button } from "../../../ui/button";
import { RelativeTime } from "../../../ui/relative-time";
import { formatCost } from "../admin-usage-shared";
import { SEVERITY_DOT, useRiskLabel } from "./chips";
import { useIssueCopy } from "./copy";
import { govHref } from "./links";
import { GovCard } from "./shell";
import type {
	GovIssue,
	GovOverview,
	GovReviewItem,
	GovRisk,
	GovRiskCounts,
	GovSeverity,
} from "./types";

const REVIEW_PREVIEW = 6;
const RISK_ROWS: readonly GovRisk[] = [
	"prohibited",
	"high",
	"limited",
	"minimal",
	"not_assessed",
	"no_ai",
];
const RISK_BAR: Record<GovRisk, string> = {
	prohibited: "bg-critical-solid",
	high: "bg-critical-solid",
	limited: "bg-warning-solid",
	minimal: "bg-info-solid/60",
	not_assessed: "bg-unknown-solid/50",
	no_ai: "bg-muted-foreground/25",
};

export const GOV_INBOX_ID = "gov-inbox";

export function Headline({
	blocking,
	action,
}: { blocking: number; action: number }) {
	const { t } = useTranslation("admin");
	const blockingPart = t(
		"govHeadlineBlocking",
		"{{count}} things are blocking",
		{
			count: blocking,
			defaultValue_one: "{{count}} thing is blocking",
		},
	);
	const actionPart = t("govHeadlineAction", "{{count}} need action", {
		count: action,
		defaultValue_one: "{{count}} needs action",
	});
	if (blocking > 0 && action > 0)
		return (
			<>
				{t("govHeadlineBoth", "{{blocking}}, {{action}}", {
					blocking: blockingPart,
					action: actionPart,
				})}
			</>
		);
	if (blocking > 0) return <>{blockingPart}</>;
	if (action > 0)
		return (
			<>
				{t("govHeadlineNothingBlocking", "Nothing is blocking, {{action}}", {
					action: actionPart,
				})}
			</>
		);
	return <>{t("govHeadlineAllClear", "All clear")}</>;
}

export function KpiGrid({
	data,
	inboxHref = `#${GOV_INBOX_ID}`,
}: {
	data: GovOverview;
	/** Where the Blocking figure leads: the inbox on this page, or on the Overview. */
	inboxHref?: string;
}) {
	const { t } = useTranslation("admin");
	const { kpis } = data;
	return (
		<section
			aria-label={t("govKeyFigures", "Key figures")}
			className={cn(
				"grid gap-3",
				data.aiActEnabled ? "sm:grid-cols-2 lg:grid-cols-4" : "sm:grid-cols-3",
			)}
		>
			<KpiCard
				href={inboxHref}
				label={t("govKpiBlocking", "Blocking")}
				value={String(kpis.blocking)}
				tone={kpis.blocking > 0 ? "text-critical" : undefined}
				sub={t("govKpiBlockingSub", "stop a publish")}
			/>
			<KpiCard
				href={govHref.reviews()}
				label={t("govKpiWaiting", "Waiting for review")}
				value={String(kpis.waitingForReview)}
				sub={
					kpis.oldestReviewAt
						? t("govKpiOldest", "oldest {{when}}", {
								when: formatRelativeTime(kpis.oldestReviewAt),
							})
						: t("govKpiNothingWaiting", "nothing waiting")
				}
			/>
			{data.aiActEnabled ? (
				<KpiCard
					href={govHref.aiAct()}
					label={t("govKpiHighRisk", "High-risk AI systems")}
					value={String(kpis.highRisk)}
					sub={t("govKpiHighRiskSub", "{{count}} with open duties", {
						count: kpis.highRiskOpen,
					})}
				/>
			) : null}
			<KpiCard
				href={govHref.projects()}
				label={t("govKpiSpend", "AI spend · 30 days")}
				value={formatCost(kpis.aiSpend30dMicros)}
				sub={t("govKpiSpendSub", "across {{count}} projects", {
					count: kpis.spendingProjects,
					defaultValue_one: "across {{count}} project",
				})}
			/>
		</section>
	);
}

function KpiCard({
	href,
	label,
	value,
	sub,
	tone,
}: {
	href: string;
	label: string;
	value: string;
	sub: string;
	tone?: string;
}) {
	const content = (
		<>
			<span className="block text-xs text-muted-foreground">{label}</span>
			<span
				className={cn(
					"mt-1 block text-[28px] font-semibold leading-tight tabular-nums",
					tone,
				)}
			>
				{value}
			</span>
			<span className="mt-0.5 block text-xs text-muted-foreground">{sub}</span>
		</>
	);
	const className =
		"block rounded-xl border bg-card px-[18px] py-4 text-foreground transition-colors hover:border-foreground/20 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";
	if (href.startsWith("#"))
		return (
			<a href={href} className={className}>
				{content}
			</a>
		);
	return (
		<Link href={href} className={className}>
			{content}
		</Link>
	);
}

export function useSeverityLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(severity: GovSeverity) =>
			({
				blocking: t("govSeverityBlocking", "Blocking"),
				action: t("govSeverityAction", "Needs action"),
				upcoming: t("govSeverityUpcoming", "Coming up"),
			})[severity],
		[t],
	);
}

export function IssueRow({
	issue,
	showSeverity = false,
}: {
	issue: GovIssue;
	/** Leading dot for lists that mix severities. */
	showSeverity?: boolean;
}) {
	const { t } = useTranslation("admin");
	const issueCopy = useIssueCopy();
	const severityLabel = useSeverityLabel();
	const copy = issueCopy(issue);
	return (
		<li className="flex flex-wrap items-center gap-3 border-t border-border/60 px-5 py-3">
			<div className="flex min-w-0 flex-[1_1_360px] items-start gap-2.5">
				{showSeverity ? (
					<span
						role="img"
						aria-label={severityLabel(issue.severity)}
						title={severityLabel(issue.severity)}
						className={cn(
							"mt-1.5 size-2 shrink-0 rounded-full",
							SEVERITY_DOT[issue.severity],
						)}
					/>
				) : null}
				<div className="min-w-0">
					<p className="text-sm font-medium leading-snug">{copy.title}</p>
					<p className="mt-0.5 text-xs text-muted-foreground">
						<Link
							href={govHref.project(issue.appId)}
							className="text-primary hover:underline"
						>
							{issue.appName}
						</Link>
						{copy.why ? ` · ${copy.why}` : null}
					</p>
				</div>
			</div>
			<IssueWhen issue={issue} />
			<Button asChild variant="outline" size="sm">
				<Link
					href={copy.href}
					aria-label={t(
						"govIssueActionLabel",
						"{{action}}: {{title}} in {{project}}",
						{
							action: copy.action,
							title: copy.title,
							project: issue.appName,
						},
					)}
				>
					{copy.action}
				</Link>
			</Button>
		</li>
	);
}

function IssueWhen({ issue }: { issue: GovIssue }) {
	const { t } = useTranslation("admin");
	if (issue.dueAt)
		return (
			<span className="whitespace-nowrap text-xs text-muted-foreground">
				{t("govDue", "due")} <RelativeTime value={issue.dueAt} />
			</span>
		);
	if (issue.since)
		return (
			<RelativeTime
				value={issue.since}
				className="whitespace-nowrap text-xs text-muted-foreground"
			/>
		);
	return null;
}

export function ReviewQueue({
	reviews,
	waiting,
	limit = REVIEW_PREVIEW,
}: { reviews: GovReviewItem[]; waiting: number; limit?: number }) {
	const { t } = useTranslation("admin");
	const visible = reviews.slice(0, limit);
	const more = Math.max(waiting, reviews.length) - visible.length;
	return (
		<GovCard aria-labelledby="gov-review-queue" className="px-5 py-[18px]">
			<div className="flex items-baseline justify-between gap-3">
				<h2 id="gov-review-queue" className="text-[15px] font-semibold">
					{t("govWaitingForReview", "Waiting for review")}
				</h2>
				<Link
					href={govHref.reviews()}
					className="text-sm text-primary hover:underline"
				>
					{t("govOpen", "Open")}
				</Link>
			</div>
			{visible.length === 0 ? (
				<p className="mt-3 text-sm text-muted-foreground">
					{t(
						"govNoReviewsWaiting",
						"Nothing is waiting for a decision right now.",
					)}
				</p>
			) : (
				<ul className="mt-3 flex flex-col gap-2.5">
					{visible.map((review) => (
						<li
							key={review.id}
							className="flex items-baseline gap-2.5 text-[13px]"
						>
							<Link
								href={govHref.reviews(review.id)}
								className="min-w-0 flex-1 truncate hover:underline"
							>
								{review.title}
							</Link>
							<RelativeTime
								value={review.requestedAt}
								style="short"
								className="shrink-0 whitespace-nowrap text-xs text-muted-foreground"
							/>
						</li>
					))}
				</ul>
			)}
			{more > 0 ? (
				<Link
					href={govHref.reviews()}
					className="mt-3 inline-block text-sm font-medium text-primary hover:underline"
				>
					{t("govMoreReviews", "{{count}} more", { count: more })}
				</Link>
			) : null}
		</GovCard>
	);
}

export function RiskBreakdown({ counts }: { counts: GovRiskCounts }) {
	const { t } = useTranslation("admin");
	const riskLabel = useRiskLabel();
	const rows = RISK_ROWS.filter(
		(risk) => risk !== "prohibited" || counts.prohibited > 0,
	);
	const max = Math.max(1, ...rows.map((risk) => counts[risk] ?? 0));
	return (
		<GovCard aria-labelledby="gov-risk-breakdown" className="px-5 py-[18px]">
			<div className="flex items-baseline justify-between gap-3">
				<h2 id="gov-risk-breakdown" className="text-[15px] font-semibold">
					{t("govProjectsByRisk", "Projects by EU AI Act risk")}
				</h2>
				<Link
					href={govHref.aiAct()}
					className="text-sm text-primary hover:underline"
				>
					{t("govOpen", "Open")}
				</Link>
			</div>
			<ul className="mt-3 flex flex-col gap-2">
				{rows.map((risk) => {
					const count = counts[risk] ?? 0;
					const label = riskLabel(risk);
					return (
						<li key={risk} className="flex items-center gap-2.5 text-[13px]">
							<span className="w-[110px] shrink-0">{label}</span>
							<span
								role="img"
								aria-label={t("govRiskBarLabel", "{{label}}: {{count}}", {
									label,
									count,
								})}
								className="h-2 flex-1 overflow-hidden rounded bg-muted"
							>
								<span
									className={cn("block h-full", RISK_BAR[risk])}
									style={{ width: `${Math.round((count / max) * 100)}%` }}
								/>
							</span>
							<span className="w-[22px] text-right font-semibold tabular-nums">
								{count}
							</span>
						</li>
					);
				})}
			</ul>
		</GovCard>
	);
}
