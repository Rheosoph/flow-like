"use client";

import { useTranslation } from "@flow-like/locales";
import { ChevronDown, FileText, Workflow } from "lucide-react";
import Link from "next/link";
import { type ReactNode, useState } from "react";
import { cn } from "../../../../lib/utils";
import { Button } from "../../../ui/button";
import {
	Collapsible,
	CollapsibleContent,
	CollapsibleTrigger,
} from "../../../ui/collapsible";
import { RelativeTime } from "../../../ui/relative-time";
import { Skeleton } from "../../../ui/skeleton";
import { AdminAiActAssessmentCard } from "../admin-ai-act-assessment-card";
import {
	AssessmentStatusChip,
	RiskChip,
	SEVERITY_DOT,
	StatusChip,
} from "./chips";
import { useIssueCopy } from "./copy";
import { govHref } from "./links";
import {
	CHANGE_DOT,
	useChangeCopy,
	useReviewKindLabel,
	useReviewTitle,
	useThreadStatusLabel,
} from "./reviews-copy";
import {
	ReviewContentPreview,
	type ReviewPreviewTarget,
} from "./reviews-preview";
import { GovCard } from "./shell";
import type { GovAssessmentSummary, GovReviewDetail } from "./types";

function SectionCard({
	title,
	children,
	className,
}: {
	title: string;
	children: ReactNode;
	className?: string;
}) {
	return (
		<GovCard aria-label={title} className={className}>
			<h3 className="px-5 pt-4 pb-1.5 text-[15px] font-semibold">{title}</h3>
			{children}
		</GovCard>
	);
}

/** The middle column: what the request is, what changes, and what the reviewer can look at. */
export function ReviewDetailColumn({ detail }: { detail: GovReviewDetail }) {
	const { item } = detail;
	const showAssessment =
		!!detail.assessment &&
		(item.kind === "assessment" || item.kind === "publication");
	return (
		<div className="flex flex-col gap-5 px-4 pt-6 pb-12 sm:px-7">
			<ReviewHeader detail={detail} />
			<ChangesCard detail={detail} />
			{detail.issues.length > 0 ? <IssuesCard detail={detail} /> : null}
			{item.kind === "publication" && item.appId ? (
				<LookInsideCard detail={detail} appId={item.appId} />
			) : null}
			{item.kind === "suite" ? <SuiteAppsCard detail={detail} /> : null}
			{showAssessment && detail.assessment ? (
				<AssessmentCard assessment={detail.assessment} appId={item.appId} />
			) : null}
			<ConversationCard detail={detail} />
		</div>
	);
}

function ReviewHeader({ detail }: { detail: GovReviewDetail }) {
	const { t } = useTranslation("admin");
	const kindLabel = useReviewKindLabel();
	const title = useReviewTitle();
	const { item } = detail;
	const requester = item.requestedBy?.name;
	return (
		<div>
			<p className="text-xs text-muted-foreground">
				{requester
					? t("govReviewsFrom", "{{kind}} · from {{name}},", {
							kind: kindLabel(item.kind),
							name: requester,
						})
					: `${kindLabel(item.kind)} ·`}{" "}
				<RelativeTime value={item.requestedAt} />
			</p>
			<h2 className="mt-1.5 text-[22px] leading-tight font-semibold break-words">
				{title(detail)}
			</h2>
			{item.appId ? (
				<Link
					href={govHref.project(item.appId)}
					className="mt-2 inline-block text-sm text-primary hover:underline"
				>
					{t("govReviewsOpenProject", "Open project")}
				</Link>
			) : null}
		</div>
	);
}

function ChangesCard({ detail }: { detail: GovReviewDetail }) {
	const { t } = useTranslation("admin");
	const changeText = useChangeCopy();
	return (
		<SectionCard title={t("govReviewsChanges", "What changes if you approve")}>
			{detail.changes.length === 0 ? (
				<p className="px-5 pt-1 pb-4 text-sm text-muted-foreground">
					{t("govReviewsNoChanges", "Nothing unusual.")}
				</p>
			) : (
				<ul className="m-0 mt-1 list-none p-0">
					{detail.changes.map((change, index) => (
						<li
							key={`${change.kind}-${index}`}
							className="flex gap-3 border-t px-5 py-2.5 text-sm leading-relaxed"
						>
							<span
								aria-hidden="true"
								className={cn(
									"mt-1.5 size-2 shrink-0 rounded-full",
									CHANGE_DOT[change.severity],
								)}
							/>
							<span className="flex-1">{changeText(change)}</span>
						</li>
					))}
				</ul>
			)}
		</SectionCard>
	);
}

function IssuesCard({ detail }: { detail: GovReviewDetail }) {
	const { t } = useTranslation("admin");
	const issueCopy = useIssueCopy();
	return (
		<SectionCard title={t("govReviewsIssues", "Issues on this project")}>
			<ul className="m-0 mt-1 list-none p-0">
				{detail.issues.map((issue) => {
					const copy = issueCopy(issue);
					return (
						<li
							key={issue.id}
							className="flex items-start gap-3 border-t px-5 py-2.5 text-sm"
						>
							<span
								aria-hidden="true"
								className={cn(
									"mt-1.5 size-2 shrink-0 rounded-full",
									SEVERITY_DOT[issue.severity],
								)}
							/>
							<span className="min-w-0 flex-1">
								<span className="block">{copy.title}</span>
								{copy.why ? (
									<span className="block text-xs text-muted-foreground">
										{copy.why}
									</span>
								) : null}
							</span>
							<Link
								href={copy.href}
								className="shrink-0 text-sm text-primary hover:underline"
							>
								{copy.action}
							</Link>
						</li>
					);
				})}
			</ul>
		</SectionCard>
	);
}

function LookInsideCard({
	detail,
	appId,
}: { detail: GovReviewDetail; appId: string }) {
	const { t } = useTranslation("admin");
	const [target, setTarget] = useState<ReviewPreviewTarget | null>(null);
	const untitled = t("govReviewsUntitled", "Untitled");
	const empty = detail.boards.length === 0 && detail.pages.length === 0;
	return (
		<SectionCard
			title={t("govReviewsLookInside", "Look inside")}
			className="pb-4"
		>
			{empty ? (
				<p className="px-5 pt-1 text-sm text-muted-foreground">
					{t(
						"govReviewsNothingInside",
						"This app has no boards or pages to show.",
					)}
				</p>
			) : (
				<div className="flex flex-wrap gap-2 px-5 pt-2">
					{detail.boards.map((board) => (
						<Button
							key={board.boardId}
							type="button"
							variant="outline"
							size="sm"
							onClick={() =>
								setTarget({
									type: "board",
									boardId: board.boardId,
									name: board.name ?? untitled,
								})
							}
						>
							<Workflow aria-hidden="true" />
							{board.name ?? untitled}
						</Button>
					))}
					{detail.pages.map((page) => (
						<Button
							key={page.pageId}
							type="button"
							variant="outline"
							size="sm"
							onClick={() =>
								setTarget({
									type: "page",
									pageId: page.pageId,
									boardId: page.boardId,
									name: page.name ?? untitled,
								})
							}
						>
							<FileText aria-hidden="true" />
							{t("govReviewsPageName", "Page: {{name}}", {
								name: page.name ?? untitled,
							})}
						</Button>
					))}
				</div>
			)}
			<ReviewContentPreview
				appId={appId}
				target={target}
				onClose={() => setTarget(null)}
			/>
		</SectionCard>
	);
}

function SuiteAppsCard({ detail }: { detail: GovReviewDetail }) {
	const { t } = useTranslation("admin");
	return (
		<SectionCard title={t("govReviewsSuiteApps", "Apps in this suite")}>
			{detail.apps.length === 0 ? (
				<p className="px-5 pt-1 pb-4 text-sm text-muted-foreground">
					{t("govReviewsSuiteEmpty", "This suite has no apps yet.")}
				</p>
			) : (
				<ul className="m-0 mt-1 list-none p-0">
					{detail.apps.map((app) => (
						<li
							key={app.appId}
							className="flex flex-wrap items-center gap-2 border-t px-5 py-2.5 text-sm"
						>
							<Link
								href={govHref.project(app.appId)}
								className="min-w-0 flex-1 truncate text-primary hover:underline"
							>
								{app.name}
							</Link>
							<RiskChip risk={app.risk} />
							<AssessmentStatusChip status={app.assessmentStatus} />
						</li>
					))}
				</ul>
			)}
		</SectionCard>
	);
}

function useBandLabel() {
	const { t } = useTranslation("admin");
	return (band: string | null) => {
		switch (band?.toLowerCase()) {
			case "green":
				return t("govBandGreen", "Ready");
			case "amber":
				return t("govBandAmber", "Needs attention");
			case "red":
				return t("govBandRed", "At risk");
			default:
				return band ?? "";
		}
	};
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
	return (
		<div className="flex flex-col gap-1">
			<dt className="text-xs text-muted-foreground">{label}</dt>
			<dd className="m-0 text-sm">{children}</dd>
		</div>
	);
}

function AssessmentCard({
	assessment,
	appId,
}: {
	assessment: GovAssessmentSummary;
	appId: string | null;
}) {
	const { t } = useTranslation("admin");
	const band = useBandLabel();
	const [answersOpen, setAnswersOpen] = useState(false);
	const readiness =
		assessment.conformityScore === null
			? t("govReviewsNoScore", "Not scored yet")
			: [
					t("govReviewsScore", "{{score}} of 100", {
						score: assessment.conformityScore,
					}),
					band(assessment.conformityBand),
				]
					.filter(Boolean)
					.join(" · ");
	return (
		<SectionCard
			title={t("govReviewsAssessment", "EU AI Act assessment")}
			className="pb-4"
		>
			<dl className="m-0 grid grid-cols-2 gap-x-6 gap-y-4 px-5 pt-2 sm:grid-cols-3">
				<Fact label={t("govReviewsRisk", "Risk")}>
					<RiskChip risk={assessment.risk} />
				</Fact>
				<Fact label={t("govReviewsStatus", "Status")}>
					<AssessmentStatusChip status={assessment.status} />
				</Fact>
				<Fact label={t("govReviewsReadiness", "Readiness")}>{readiness}</Fact>
				<Fact label={t("govReviewsResponsible", "Responsible person")}>
					{assessment.responsibleName ?? (
						<span className="text-muted-foreground">
							{t("govReviewsNobodyNamed", "Nobody named")}
						</span>
					)}
				</Fact>
				<Fact label={t("govReviewsSubmitted", "Submitted")}>
					{assessment.submittedAt ? (
						<RelativeTime value={assessment.submittedAt} />
					) : (
						<span className="text-muted-foreground">
							{t("govReviewsNotSubmitted", "Not yet")}
						</span>
					)}
				</Fact>
			</dl>
			{assessment.rationale.length > 0 ? (
				<details className="mx-5 mt-4 border-t pt-3">
					<summary className="cursor-pointer text-sm">
						{t("govReviewsRationale", "Why this risk class ({{count}})", {
							count: assessment.rationale.length,
						})}
					</summary>
					<ul className="mt-2 list-disc space-y-1 pl-5 text-sm text-muted-foreground">
						{assessment.rationale.map((line) => (
							<li key={line}>{line}</li>
						))}
					</ul>
				</details>
			) : null}
			{appId ? (
				<Collapsible
					open={answersOpen}
					onOpenChange={setAnswersOpen}
					className="mx-5 mt-3 border-t pt-3"
				>
					<CollapsibleTrigger asChild>
						<button
							type="button"
							className="flex w-full items-center gap-2 text-left text-sm font-medium hover:text-primary"
						>
							<ChevronDown
								aria-hidden="true"
								className={cn(
									"size-4 transition-transform",
									!answersOpen && "-rotate-90",
								)}
							/>
							{t("govReviewsOwnerAnswers", "Owner’s answers")}
						</button>
					</CollapsibleTrigger>
					<CollapsibleContent className="pt-3">
						{answersOpen ? <AdminAiActAssessmentCard appId={appId} /> : null}
					</CollapsibleContent>
				</Collapsible>
			) : null}
		</SectionCard>
	);
}

function ConversationCard({ detail }: { detail: GovReviewDetail }) {
	const { t } = useTranslation("admin");
	const statusLabel = useThreadStatusLabel();
	return (
		<SectionCard
			title={t("govReviewsConversation", "Conversation")}
			className="pb-4"
		>
			{detail.thread.length === 0 ? (
				<p className="px-5 pt-1 text-sm text-muted-foreground">
					{t("govReviewsNoMessages", "No messages yet.")}
				</p>
			) : (
				<ol className="m-0 flex list-none flex-col gap-3 px-5 pt-2">
					{detail.thread.map((entry, index) => (
						<li
							key={`${entry.at}-${index}`}
							className="text-sm leading-relaxed"
						>
							<span className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
								<span>
									{entry.authorName ?? t("govReviewsSomeone", "Someone")} ·{" "}
									<RelativeTime value={entry.at} />
								</span>
								{entry.status ? (
									<StatusChip tone="muted">
										{statusLabel(entry.status)}
									</StatusChip>
								) : null}
							</span>
							{entry.message ? (
								<p className="mt-0.5 whitespace-pre-wrap break-words">
									{entry.message}
								</p>
							) : null}
						</li>
					))}
				</ol>
			)}
		</SectionCard>
	);
}

export function ReviewDetailSkeleton() {
	return (
		<div className="flex flex-col gap-5 px-4 pt-6 pb-12 sm:px-7">
			<div className="flex flex-col gap-2">
				<Skeleton className="h-3 w-48" />
				<Skeleton className="h-7 w-2/3" />
				<Skeleton className="h-4 w-24" />
			</div>
			<Skeleton className="h-36 w-full rounded-xl" />
			<Skeleton className="h-24 w-full rounded-xl" />
			<Skeleton className="h-28 w-full rounded-xl" />
		</div>
	);
}
