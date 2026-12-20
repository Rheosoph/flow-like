"use client";

import { useTranslation } from "@flow-like/locales";
import { ChevronRight } from "lucide-react";
import Link from "next/link";
import { useMemo } from "react";
import { gradeRank } from "../../../../lib/board-assessment";
import { Button } from "../../../ui/button";
import { RelativeTime } from "../../../ui/relative-time";
import { formatCost } from "../admin-usage-shared";
import { SEVERITY_TONE, StatusChip } from "./chips";
import { useIssueCopy } from "./copy";
import { GradeChip, useCountsText } from "./findings-parts";
import { type GovProjectTab, govHref } from "./links";
import { ProjectInterfaceApproval } from "./project-interface-approval";
import {
	EmptyNote,
	SectionCard,
	SectionHeading,
	StatCard,
	type StatDetailTone,
	StatGrid,
	formatDay,
	percentOf,
	useSeverityLabel,
} from "./project-shared";
import { useReviewKindLabel } from "./reviews-copy";
import { GovCard } from "./shell";
import type {
	GovBoard,
	GovIssue,
	GovProjectDetail,
	GovReviewItem,
} from "./types";

type OnTab = (tab: GovProjectTab) => void;

const SEVERITY_ORDER = { blocking: 0, action: 1, upcoming: 2 } as const;

function IssueRow({ issue }: { issue: GovIssue }) {
	const { t } = useTranslation("admin");
	const copyOf = useIssueCopy();
	const severity = useSeverityLabel();
	const copy = copyOf(issue);
	const why = [
		copy.why,
		issue.dueAt
			? t("govDueOn", "due {{date}}", { date: formatDay(issue.dueAt) })
			: null,
	]
		.filter(Boolean)
		.join(" · ");
	return (
		<li className="flex flex-wrap items-center gap-3 border-t border-border/60 px-5 py-3">
			<StatusChip tone={SEVERITY_TONE[issue.severity]}>
				{severity(issue.severity)}
			</StatusChip>
			<div className="min-w-0 flex-[1_1_320px]">
				<p className="text-sm font-medium">{copy.title}</p>
				{why ? (
					<p className="mt-0.5 text-xs text-muted-foreground">{why}</p>
				) : null}
			</div>
			<Button asChild variant="outline" size="sm">
				<Link href={copy.href}>{copy.action}</Link>
			</Button>
		</li>
	);
}

function NextSteps({ issues }: { issues: GovIssue[] }) {
	const { t } = useTranslation("admin");
	const sorted = useMemo(
		() =>
			[...issues].sort(
				(a, b) => SEVERITY_ORDER[a.severity] - SEVERITY_ORDER[b.severity],
			),
		[issues],
	);
	return (
		<SectionCard id="gov-project-next" title={t("govNextSteps", "Next steps")}>
			{sorted.length === 0 ? (
				<EmptyNote>
					{t("govNextStepsEmpty", "Nothing to do. Every check passes.")}
				</EmptyNote>
			) : (
				<ul>
					{sorted.map((issue) => (
						<IssueRow key={issue.id} issue={issue} />
					))}
				</ul>
			)}
		</SectionCard>
	);
}

function useModelFact(detail: GovProjectDetail) {
	const { t } = useTranslation("admin");
	return useMemo((): { detail: string; tone: StatDetailTone } => {
		const models = detail.uses.models;
		if (models.length === 0)
			return { detail: t("govFactNoneFound", "none found"), tone: "muted" };
		const count = (approval: string) =>
			models.filter((m) => m.approval === approval).length;
		const blocked = count("blocked");
		const review = count("needs_review");
		const restricted = count("restricted");
		if (blocked > 0)
			return {
				detail: t("govFactModelsBlocked", "{{n}} blocked", { n: blocked }),
				tone: "critical",
			};
		if (review > 0)
			return {
				detail: t("govFactModelsReview", "{{n}} need review", { n: review }),
				tone: "warning",
			};
		if (restricted > 0)
			return {
				detail: t("govFactModelsRestricted", "{{n}} restricted", {
					n: restricted,
				}),
				tone: "muted",
			};
		return { detail: t("govFactModelsApproved", "all approved"), tone: "good" };
	}, [detail.uses.models, t]);
}

function useBoardFact(boards: GovBoard[]) {
	const { t } = useTranslation("admin");
	return useMemo((): { detail: string; tone: StatDetailTone } => {
		if (boards.length === 0)
			return { detail: t("govFactBoardsNone", "none yet"), tone: "muted" };
		const blocking = boards.filter((board) => board.counts.blocking > 0).length;
		const high = boards.filter(
			(board) => board.counts.blocking === 0 && board.counts.high > 0,
		).length;
		if (blocking > 0)
			return {
				detail: t("govFactBoardsBlocking", "{{count}} blocking", {
					count: blocking,
				}),
				tone: "critical",
			};
		if (high > 0)
			return {
				detail: t("govFactBoardsAction", "{{count}} need action", {
					count: high,
				}),
				tone: "warning",
			};
		return {
			detail: t("govFactBoardsClear", "none need action"),
			tone: "muted",
		};
	}, [boards, t]);
}

function AtAGlance({
	detail,
	onTab,
}: { detail: GovProjectDetail; onTab: OnTab }) {
	const { t } = useTranslation("admin");
	const models = useModelFact(detail);
	const { uses, people, cost } = detail;
	const boards = useBoardFact(uses.boards);
	const technical = people.technicalUsers.length;
	const budgetPercent = percentOf(
		cost.budget.usedMicros,
		cost.budget.limitMicros,
	);
	const budgetTone: StatDetailTone =
		budgetPercent === null
			? "muted"
			: budgetPercent > 100
				? "critical"
				: budgetPercent >= 80
					? "warning"
					: "muted";
	const sourceNames = uses.dataSources
		.slice(0, 3)
		.map((source) => source.name)
		.join(", ");

	const personal =
		uses.personalData === true
			? {
					value: t("govYes", "Yes"),
					detail: t("govFactPersonalYes", "in the data it handles"),
				}
			: uses.personalData === false
				? {
						value: t("govNo", "No"),
						detail: t("govFactPersonalNo", "none declared"),
					}
				: {
						value: t("govUnknown", "Unknown"),
						detail: t("govFactPersonalUnknown", "not answered yet"),
					};

	return (
		<section
			aria-labelledby="gov-project-glance"
			className="flex flex-col gap-3"
		>
			<SectionHeading
				id="gov-project-glance"
				title={t("govAtAGlance", "At a glance")}
			/>
			<StatGrid>
				<StatCard
					label={t("govFactModels", "Models")}
					value={uses.models.length}
					detail={models.detail}
					detailTone={models.tone}
					onClick={() => onTab("uses")}
				/>
				<StatCard
					label={t("govFactBoards", "Boards")}
					value={uses.boards.length}
					detail={boards.detail}
					detailTone={boards.tone}
					onClick={() => onTab("checks")}
				/>
				<StatCard
					label={t("govFactPeople", "People")}
					value={people.members.length + technical}
					detail={
						technical === 0
							? t("govFactPeopleNoTech", "no technical users")
							: technical === 1
								? t("govFactPeopleTechOne", "incl. 1 technical user")
								: t("govFactPeopleTechMany", "incl. {{n}} technical users", {
										n: technical,
									})
					}
					onClick={() => onTab("people")}
				/>
				<StatCard
					label={t("govFactSpend", "Spend · 30 d")}
					value={formatCost(cost.aiSpend30dMicros)}
					detail={
						budgetPercent === null
							? t("govFactNoBudget", "no budget set")
							: t("govFactBudgetPercent", "{{percent}}% of budget", {
									percent: budgetPercent,
								})
					}
					detailTone={budgetTone}
					onClick={() => onTab("cost")}
				/>
				<StatCard
					label={t("govFactPersonalData", "Personal data")}
					value={personal.value}
					detail={personal.detail}
					detailTone={uses.personalData === true ? "warning" : "muted"}
					onClick={() => onTab("uses")}
				/>
				<StatCard
					label={t("govFactDataSources", "Data sources")}
					value={uses.dataSources.length}
					detail={sourceNames || t("govFactSourcesNone", "none connected")}
					onClick={() => onTab("uses")}
				/>
			</StatGrid>
		</section>
	);
}

function Purpose({ description }: { description: string | null }) {
	const { t } = useTranslation("admin");
	return (
		<GovCard aria-labelledby="gov-project-purpose" className="px-5 py-4">
			<SectionHeading
				id="gov-project-purpose"
				title={t("govPurpose", "What it’s for")}
			/>
			<p className="mt-2 whitespace-pre-line text-sm leading-relaxed text-muted-foreground">
				{description?.trim() ||
					t("govPurposeEmpty", "The owner hasn’t described this project yet.")}
			</p>
		</GovCard>
	);
}

const BOARD_PREVIEW = 4;

function BoardChecks({ boards, onTab }: { boards: GovBoard[]; onTab: OnTab }) {
	const { t } = useTranslation("admin");
	const countsText = useCountsText();
	const worst = useMemo(
		() =>
			[...boards]
				.sort((a, b) => gradeRank(b.grade) - gradeRank(a.grade))
				.slice(0, BOARD_PREVIEW),
		[boards],
	);
	return (
		<GovCard aria-labelledby="gov-project-checks" className="px-5 py-4">
			<SectionHeading
				id="gov-project-checks"
				title={t("govProjectTabChecks", "Board checks")}
			/>
			{worst.length > 0 ? (
				<ul className="mt-2 flex flex-col gap-2">
					{worst.map((board) => (
						<li key={board.boardId} className="flex items-center gap-2.5">
							<GradeChip grade={board.grade} />
							<span className="min-w-0 flex-1">
								<span className="block truncate text-sm font-medium">
									{board.name ?? t("govUnnamedBoard", "Unnamed board")}
								</span>
								<span className="block text-xs text-muted-foreground">
									{countsText(board.counts)}
								</span>
							</span>
						</li>
					))}
				</ul>
			) : (
				<p className="mt-2 text-sm text-muted-foreground">
					{t("govFindingsNoBoards", "This project has no boards yet.")}
				</p>
			)}
			<Button
				variant="link"
				className="mt-1 h-auto px-0 py-1"
				onClick={() => onTab("checks")}
			>
				{t("govBoardChecksAll", "All board checks")}
			</Button>
		</GovCard>
	);
}

function OpenReviews({ reviews }: { reviews: GovReviewItem[] }) {
	const { t } = useTranslation("admin");
	const kindLabel = useReviewKindLabel();
	return (
		<SectionCard
			id="gov-project-reviews"
			title={t("govOpenReviews", "Open reviews")}
		>
			<ul>
				{reviews.map((review) => (
					<li key={review.id} className="border-t border-border/60">
						<Link
							href={govHref.reviews(review.id)}
							className="flex items-center gap-3 px-5 py-3 transition-colors hover:bg-muted/40"
						>
							<span className="min-w-0 flex-1">
								<span className="block truncate text-sm font-medium">
									{review.title}
								</span>
								<span className="mt-0.5 block text-xs text-muted-foreground">
									{kindLabel(review.kind)} ·{" "}
									<RelativeTime value={review.requestedAt} />
									{review.requestedBy?.name
										? ` · ${t("govRequestedBy", "by {{name}}", { name: review.requestedBy.name })}`
										: ""}
								</span>
							</span>
							<ChevronRight
								aria-hidden="true"
								className="size-4 text-muted-foreground"
							/>
						</Link>
					</li>
				))}
			</ul>
		</SectionCard>
	);
}

export function ProjectOverviewTab({
	detail,
	onTab,
}: {
	detail: GovProjectDetail;
	onTab: OnTab;
}) {
	return (
		<div className="flex flex-wrap items-start gap-6">
			<div className="flex min-w-0 flex-[999_1_600px] flex-col gap-6">
				<NextSteps issues={detail.issues} />
				<AtAGlance detail={detail} onTab={onTab} />
			</div>
			<aside className="flex min-w-0 flex-[1_1_300px] flex-col gap-4">
				{detail.openReviews.length > 0 ? (
					<OpenReviews reviews={detail.openReviews} />
				) : null}
				<Purpose description={detail.description} />
				<ProjectInterfaceApproval
					key={detail.project.appId}
					appId={detail.project.appId}
					name={detail.project.name}
					approved={detail.interfaceApproved}
				/>
				<BoardChecks boards={detail.uses.boards} onTab={onTab} />
			</aside>
		</div>
	);
}
