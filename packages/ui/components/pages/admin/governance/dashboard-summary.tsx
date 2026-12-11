"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowRight } from "lucide-react";
import Link from "next/link";
import { Button } from "../../../ui/button";
import { RelativeTime } from "../../../ui/relative-time";
import { Skeleton } from "../../../ui/skeleton";
import { QueryErrorState } from "../admin-usage-shared";
import { useGovOverview } from "./api";
import { govHref } from "./links";
import {
	GOV_INBOX_ID,
	Headline,
	IssueRow,
	KpiGrid,
	ReviewQueue,
	RiskBreakdown,
} from "./overview-parts";
import { GovCard } from "./shell";
import type { GovOverview } from "./types";

const ISSUE_PREVIEW = 6;
const REVIEW_PREVIEW = 5;
const INBOX_HREF = `${govHref.overview()}#${GOV_INBOX_ID}`;

/** The Control center's Governance tab: the Overview's figures and top issues, one click from the full section. */
export function GovernanceDashboardSummary() {
	const { t } = useTranslation("admin");
	const overview = useGovOverview();
	if (overview.data) return <SummaryContent data={overview.data} />;
	if (overview.isError)
		return (
			<QueryErrorState
				message={t(
					"govOverviewError",
					"The governance overview could not be loaded: {{message}}",
					{ message: overview.error.message },
				)}
				onRetry={() => void overview.refetch()}
				retrying={overview.isFetching}
			/>
		);
	return <SummarySkeleton />;
}

function SummaryContent({ data }: { data: GovOverview }) {
	const { t } = useTranslation("admin");
	return (
		<div className="flex flex-col gap-5">
			<div className="flex flex-wrap items-end justify-between gap-4">
				<div className="min-w-0">
					<h2 className="text-xl font-semibold tracking-tight">
						<Headline blocking={data.kpis.blocking} action={data.kpis.action} />
					</h2>
					<p className="mt-1 text-sm text-muted-foreground">
						{t("govProjectCount", "{{count}} projects", {
							count: data.projectCount,
							defaultValue_one: "{{count}} project",
						})}
						{" · "}
						{t("govChecked", "checked")} <RelativeTime value={data.checkedAt} />
					</p>
				</div>
				<Button asChild variant="outline" size="sm" className="bg-card">
					<Link href={govHref.overview()}>
						{t("govOpenGovernance", "Open governance")}
						<ArrowRight aria-hidden="true" />
					</Link>
				</Button>
			</div>
			<KpiGrid data={data} inboxHref={INBOX_HREF} />
			<div className="flex flex-wrap items-start gap-5">
				<TopIssues data={data} />
				<aside className="flex min-w-0 flex-[1_1_280px] flex-col gap-4">
					<ReviewQueue
						reviews={data.reviews}
						waiting={data.kpis.waitingForReview}
						limit={REVIEW_PREVIEW}
					/>
					{data.aiActEnabled ? (
						<RiskBreakdown counts={data.riskCounts} />
					) : null}
				</aside>
			</div>
		</div>
	);
}

function TopIssues({ data }: { data: GovOverview }) {
	const { t } = useTranslation("admin");
	const visible = data.issues.slice(0, ISSUE_PREVIEW);
	const more = data.issues.length > visible.length;
	return (
		<GovCard
			aria-labelledby="gov-dashboard-inbox"
			className="min-w-0 flex-[999_1_560px] overflow-hidden"
		>
			<div className="flex items-baseline justify-between gap-3 px-5 py-4">
				<h2 id="gov-dashboard-inbox" className="text-base font-semibold">
					{t("govInbox", "Inbox")}
				</h2>
				{more ? (
					<Link
						href={INBOX_HREF}
						className="text-sm text-primary hover:underline"
					>
						{t("govOpenFullInbox", "Open the full inbox")}
					</Link>
				) : null}
			</div>
			{visible.length === 0 ? (
				<p className="px-5 py-10 text-center text-sm text-muted-foreground">
					{t(
						"govInboxEmpty",
						"Nothing needs attention. New issues show up here as soon as a check finds them.",
					)}
				</p>
			) : (
				<ul>
					{visible.map((issue) => (
						<IssueRow key={issue.id} issue={issue} showSeverity />
					))}
				</ul>
			)}
			<div className="border-t border-border/60 px-5 py-3.5">
				<Link
					href={govHref.projects("needs_action")}
					className="text-sm font-medium text-primary hover:underline"
				>
					{t(
						"govSeeProjectsNeedingAction",
						"See all projects that need action",
					)}
				</Link>
			</div>
		</GovCard>
	);
}

function SummarySkeleton() {
	return (
		<div aria-busy="true" className="flex flex-col gap-5">
			<div className="space-y-2">
				<Skeleton className="h-7 w-80 max-w-full" />
				<Skeleton className="h-4 w-48" />
			</div>
			<div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
				{["a", "b", "c", "d"].map((key) => (
					<Skeleton key={key} className="h-[104px] rounded-xl" />
				))}
			</div>
			<div className="flex flex-wrap items-start gap-5">
				<Skeleton className="h-80 min-w-0 flex-[999_1_560px] rounded-xl" />
				<div className="flex min-w-0 flex-[1_1_280px] flex-col gap-4">
					<Skeleton className="h-36 rounded-xl" />
					<Skeleton className="h-44 rounded-xl" />
				</div>
			</div>
		</div>
	);
}
