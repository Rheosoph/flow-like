"use client";

import { useTranslation } from "@flow-like/locales";
import { Info } from "lucide-react";
import Link from "next/link";
import { useCallback, useMemo, useState } from "react";
import { cn } from "../../../../lib/utils";
import { Button } from "../../../ui/button";
import { AdminAiActAssessmentCard } from "../admin-ai-act-assessment-card";
import { AdminAiActAssessmentDetail } from "../admin-ai-act-inventory-page";
import { DutyChip, type GovTone, useRiskLabel } from "./chips";
import { useDutyTitle } from "./compliance-duties";
import { govHref } from "./links";
import {
	EmptyNote,
	SectionCard,
	SectionHeading,
	formatDate,
	formatDay,
} from "./project-shared";
import { GovCard } from "./shell";
import type {
	GovAssessmentSummary,
	GovCompliance,
	GovDuty,
	GovDutyStatus,
	GovHistoryEntry,
} from "./types";

const DUTY_ORDER: Record<GovDutyStatus, number> = {
	todo: 0,
	done: 1,
	platform: 2,
	not_needed: 3,
	untracked: 4,
};

const BANNER_TONE: Record<GovTone, string> = {
	blocking: "border-critical-line bg-critical-bg/50",
	action: "border-warning-line bg-warning-bg/50",
	ok: "border-good-line bg-good-bg/50",
	platform: "border-info-line bg-info-bg/50",
	muted: "",
};

interface BannerCopy {
	tone: GovTone;
	title: string;
	body: string;
	review: boolean;
}

function useBannerCopy() {
	const { t } = useTranslation("admin");
	return useCallback(
		(assessment: GovAssessmentSummary | null): BannerCopy => {
			if (!assessment)
				return {
					tone: "action",
					title: t("govAssessNoneTitle", "No assessment yet"),
					body: t(
						"govAssessNoneBody",
						"The owner fills in the EU AI Act assessment from the app. Once they send it, it shows up here and in Reviews.",
					),
					review: false,
				};
			const note = assessment.reviewNote?.trim() || null;
			const reviewedOn = formatDate(
				assessment.reviewedAt ?? assessment.updatedAt,
			);
			switch (assessment.status) {
				case "submitted":
					return {
						tone: "platform",
						title: t("govAssessSubmittedTitle", "Waiting for review"),
						body: assessment.submittedAt
							? t(
									"govAssessSubmittedBody",
									"The owner sent the assessment on {{date}}.",
									{
										date: formatDate(assessment.submittedAt),
									},
								)
							: t(
									"govAssessSubmittedBodyNoDate",
									"The owner sent the assessment for review.",
								),
						review: true,
					};
				case "draft":
					return note
						? {
								tone: "action",
								title: t("govAssessSentBackTitle", "Sent back to the owner"),
								body: assessment.reviewedAt
									? t("govAssessNoteOn", "{{date}}: {{note}}", {
											date: reviewedOn,
											note,
										})
									: note,
								review: false,
							}
						: {
								tone: "muted",
								title: t(
									"govAssessDraftTitle",
									"The owner is still filling it in",
								),
								body: t(
									"govAssessDraftBody",
									"The assessment is a draft. It shows up in Reviews once the owner sends it.",
								),
								review: false,
							};
				case "approved":
					return {
						tone: "ok",
						title: t("govAssessApprovedTitle", "Approved {{date}}", {
							date: reviewedOn,
						}),
						body:
							note ??
							t(
								"govAssessApprovedBody",
								"The assessment is approved. A change to the risk or the models brings it back for review.",
							),
						review: false,
					};
				case "rejected":
					return {
						tone: "blocking",
						title: t("govAssessRejectedTitle", "Rejected {{date}}", {
							date: reviewedOn,
						}),
						body:
							note ??
							t(
								"govAssessRejectedBody",
								"The owner has to change the project and send the assessment again.",
							),
						review: false,
					};
				case "blocked":
					return {
						tone: "blocking",
						title: t("govAssessBlockedTitle", "Blocked {{date}}", {
							date: reviewedOn,
						}),
						body:
							note ??
							t(
								"govAssessBlockedBody",
								"This project can’t be published until the block is lifted.",
							),
						review: false,
					};
				default:
					return {
						tone: "muted",
						title: assessment.status,
						body: "",
						review: false,
					};
			}
		},
		[t],
	);
}

function StatusBanner({
	assessment,
}: { assessment: GovAssessmentSummary | null }) {
	const { t } = useTranslation("admin");
	const copyOf = useBannerCopy();
	const copy = copyOf(assessment);
	return (
		<GovCard
			aria-labelledby="gov-compliance-status"
			className={cn(
				"flex flex-wrap items-center gap-4 px-5 py-4",
				BANNER_TONE[copy.tone],
			)}
		>
			<div className="min-w-0 flex-[1_1_520px]">
				<h2 id="gov-compliance-status" className="text-[15px] font-semibold">
					{copy.title}
				</h2>
				{copy.body ? (
					<p className="mt-1.5 whitespace-pre-line text-sm leading-relaxed text-muted-foreground">
						{copy.body}
					</p>
				) : null}
				{assessment?.responsibleName ? (
					<p className="mt-1.5 text-xs text-muted-foreground">
						{t("govAssessResponsible", "Responsible: {{name}}", {
							name: assessment.responsibleName,
						})}
					</p>
				) : null}
			</div>
			{copy.review && assessment ? (
				<Button asChild>
					<Link href={govHref.reviews(`assessment:${assessment.id}`)}>
						{t("govReviewAssessment", "Review assessment")}
					</Link>
				</Button>
			) : null}
		</GovCard>
	);
}

function readinessTone(score: number) {
	if (score >= 80) return "text-good";
	if (score >= 50) return "text-warning";
	return "text-critical";
}

function Classification({
	assessment,
}: { assessment: GovAssessmentSummary | null }) {
	const { t } = useTranslation("admin");
	const riskLabel = useRiskLabel();
	const score = assessment?.conformityScore ?? null;
	const rationale = assessment?.rationale ?? [];
	return (
		<GovCard aria-labelledby="gov-compliance-class" className="px-5 py-4">
			<SectionHeading
				id="gov-compliance-class"
				title={t("govActSeesIt", "How the EU AI Act sees it")}
			/>
			<dl className="mt-3.5 grid grid-cols-[repeat(auto-fit,minmax(220px,1fr))] gap-4">
				<div>
					<dt className="text-xs text-muted-foreground">
						{t("govRisk", "Risk")}
					</dt>
					<dd className="mt-1 text-[15px] font-semibold">
						{riskLabel(assessment?.risk ?? "not_assessed")}
					</dd>
				</div>
				<div>
					<dt className="text-xs text-muted-foreground">
						{t("govReadiness", "Readiness")}
					</dt>
					<dd className="mt-1">
						<span
							className={cn(
								"text-[15px] font-semibold tabular-nums",
								score !== null && readinessTone(score),
							)}
						>
							{score === null
								? t("govReadinessNone", "Not scored yet")
								: t("govReadinessScore", "{{score}} / 100", { score })}
						</span>
						{assessment?.conformityBand ? (
							<span className="mt-0.5 block text-sm text-muted-foreground">
								{assessment.conformityBand}
							</span>
						) : null}
					</dd>
				</div>
			</dl>
			{rationale.length > 0 ? (
				<details className="group mt-3.5 border-t border-border/60 pt-3">
					<summary className="cursor-pointer text-sm font-medium text-primary">
						{t("govWhy", "Why?")}
					</summary>
					<ul className="mt-2 list-disc space-y-1 pl-5 text-sm leading-relaxed text-muted-foreground">
						{rationale.map((line) => (
							<li key={line}>{line}</li>
						))}
					</ul>
				</details>
			) : null}
		</GovCard>
	);
}

function DutyRow({ duty }: { duty: GovDuty }) {
	const { t } = useTranslation("admin");
	const title = useDutyTitle();
	return (
		<li className="flex flex-wrap items-center gap-3 border-t border-border/60 px-5 py-3">
			<span className="flex w-28 shrink-0">
				<DutyChip status={duty.status} />
			</span>
			<div className="min-w-0 flex-[1_1_300px]">
				<p className="text-sm font-medium">{title(duty.id)}</p>
				<p className="mt-0.5 text-xs text-muted-foreground">
					{duty.status === "todo" && duty.answerKey
						? t(
								"govDutyOwnerAnswers",
								"{{article}} · the owner answers this in the assessment",
								{
									article: duty.article,
								},
							)
						: duty.article}
				</p>
			</div>
		</li>
	);
}

function useDutySummary(duties: GovDuty[]) {
	const { t } = useTranslation("admin");
	return useMemo(() => {
		const count = (status: GovDutyStatus) =>
			duties.filter((duty) => duty.status === status).length;
		const notNeeded = count("not_needed");
		const untracked = count("untracked");
		const parts = [
			t("govDutiesTodo", "{{n}} to do", { n: count("todo") }),
			t("govDutiesDone", "{{n}} done", { n: count("done") }),
			t("govDutiesPlatform", "{{n}} handled by Flow-Like", {
				n: count("platform"),
			}),
			notNeeded > 0
				? t("govDutiesNotNeeded", "{{n}} not needed", { n: notNeeded })
				: null,
			untracked > 0
				? t("govDutiesUntracked", "{{n}} not tracked here", { n: untracked })
				: null,
		];
		return parts.filter(Boolean).join(" · ");
	}, [duties, t]);
}

function Duties({ duties }: { duties: GovDuty[] }) {
	const { t } = useTranslation("admin");
	const [showAll, setShowAll] = useState(false);
	const sorted = useMemo(
		() =>
			[...duties].sort((a, b) => DUTY_ORDER[a.status] - DUTY_ORDER[b.status]),
		[duties],
	);
	const open = sorted.filter((duty) => duty.status === "todo");
	const rest = sorted.length - open.length;
	const visible = showAll ? sorted : open;
	const summary = useDutySummary(duties);

	return (
		<SectionCard
			id="gov-compliance-duties"
			title={t("govDuties", "Duties")}
			note={duties.length > 0 ? summary : undefined}
		>
			{duties.length === 0 ? (
				<EmptyNote>
					{t(
						"govDutiesEmpty",
						"No duties listed yet. They appear once the assessment sets a risk class.",
					)}
				</EmptyNote>
			) : (
				<>
					{visible.length === 0 ? (
						<EmptyNote>
							{t("govDutiesNoneOpen", "Nothing left to do.")}
						</EmptyNote>
					) : (
						<ul id="gov-duty-list">
							{visible.map((duty) => (
								<DutyRow key={duty.id} duty={duty} />
							))}
						</ul>
					)}
					{rest > 0 ? (
						<button
							type="button"
							aria-expanded={showAll}
							aria-controls="gov-duty-list"
							onClick={() => setShowAll((value) => !value)}
							className="block w-full border-t border-border/60 px-5 py-3 text-left text-sm text-primary hover:bg-muted/40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
						>
							{showAll
								? t("govDutiesShowOpen", "Show only what’s left to do")
								: t(
										"govDutiesShowRest",
										"Show the {{n}} finished, automatic and other duties",
										{
											n: rest,
										},
									)}
						</button>
					) : null}
				</>
			)}
		</SectionCard>
	);
}

function useHistorySentence() {
	const { t } = useTranslation("admin");
	return useCallback(
		(entry: GovHistoryEntry) => {
			const action = entry.action.toLowerCase();
			if (entry.kind === "assessment") {
				switch (action) {
					case "submitted":
						return t("govHistAssessSubmitted", "Assessment sent for review");
					case "approved":
						return t("govHistAssessApproved", "Assessment approved");
					case "rejected":
						return t("govHistAssessRejected", "Assessment rejected");
					case "sent_back":
					case "send_back":
					case "returned":
					case "changes_requested":
						return t(
							"govHistAssessSentBack",
							"Assessment sent back to the owner",
						);
					case "blocked":
						return t("govHistAssessBlocked", "Assessment blocked");
					case "created":
					case "draft":
						return t("govHistAssessStarted", "Assessment started");
					case "updated":
						return t("govHistAssessUpdated", "Assessment changed");
					default:
						return t("govHistAssessOther", "Assessment: {{action}}", {
							action: action.replace(/_/g, " "),
						});
				}
			}
			switch (action) {
				case "requested":
				case "submitted":
					return t("govHistPubRequested", "Publishing requested");
				case "approved":
					return t("govHistPubApproved", "Publishing approved");
				case "rejected":
					return t("govHistPubRejected", "Publishing rejected");
				case "on_hold":
					return t("govHistPubOnHold", "Publishing request put on hold");
				case "sent_back":
				case "send_back":
				case "changes_requested":
					return t("govHistPubSentBack", "Publishing request sent back");
				case "published":
					return t("govHistPubPublished", "Published");
				case "withdrawn":
				case "cancelled":
					return t("govHistPubWithdrawn", "Publishing request withdrawn");
				default:
					return t("govHistPubOther", "Publishing: {{action}}", {
						action: action.replace(/_/g, " "),
					});
			}
		},
		[t],
	);
}

function History({ history }: { history: GovHistoryEntry[] }) {
	const { t } = useTranslation("admin");
	const sentence = useHistorySentence();
	const sorted = useMemo(
		() => [...history].sort((a, b) => Date.parse(b.at) - Date.parse(a.at)),
		[history],
	);
	return (
		<GovCard aria-labelledby="gov-compliance-history" className="px-5 py-4">
			<SectionHeading
				id="gov-compliance-history"
				title={t("govHistory", "History")}
			/>
			{sorted.length === 0 ? (
				<p className="mt-2.5 text-sm text-muted-foreground">
					{t("govHistoryEmpty", "Nothing has been sent or decided yet.")}
				</p>
			) : (
				<ol className="mt-2.5 flex flex-col gap-2.5 text-sm">
					{sorted.map((entry) => (
						<li
							key={`${entry.at}:${entry.kind}:${entry.action}`}
							className="flex gap-3"
						>
							<span className="w-14 shrink-0 text-xs leading-5 text-muted-foreground">
								<time dateTime={entry.at} title={formatDate(entry.at)}>
									{formatDay(entry.at)}
								</time>
							</span>
							<div className="min-w-0 flex-1">
								<p>
									{sentence(entry)}
									{entry.actorName ? (
										<span className="text-muted-foreground">
											{" "}
											{t("govHistoryBy", "by {{name}}", {
												name: entry.actorName,
											})}
										</span>
									) : null}
								</p>
								{entry.message ? (
									<p className="mt-0.5 whitespace-pre-line text-xs text-muted-foreground">
										{entry.message}
									</p>
								) : null}
							</div>
						</li>
					))}
				</ol>
			)}
			<Link
				href={govHref.audit()}
				className="mt-3 inline-block text-sm font-medium text-primary hover:underline"
			>
				{t("govFullAuditTrail", "Full audit trail")}
			</Link>
		</GovCard>
	);
}

function ModuleOff() {
	const { t } = useTranslation("admin");
	return (
		<GovCard className="flex items-start gap-3 px-5 py-4">
			<Info
				aria-hidden="true"
				className="mt-0.5 size-4 shrink-0 text-muted-foreground"
			/>
			<p className="text-sm text-muted-foreground">
				{t("govAiActOff", "The EU AI Act module is turned off for this hub.")}
			</p>
		</GovCard>
	);
}

export function ProjectComplianceTab({
	appId,
	compliance,
}: {
	appId: string;
	compliance: GovCompliance;
}) {
	const { t } = useTranslation("admin");
	const [showRecord, setShowRecord] = useState(false);
	if (!compliance.enabled) return <ModuleOff />;
	return (
		<div className="flex flex-col gap-6">
			<StatusBanner assessment={compliance.assessment} />
			<div className="flex flex-wrap items-start gap-6">
				<div className="flex min-w-0 flex-[999_1_600px] flex-col gap-6">
					<Classification assessment={compliance.assessment} />
					<Duties duties={compliance.duties} />
				</div>
				<aside className="flex min-w-0 flex-[1_1_300px] flex-col gap-4">
					<History history={compliance.history} />
				</aside>
			</div>
			<section
				aria-labelledby="gov-compliance-answers"
				className="flex flex-col gap-3"
			>
				<SectionHeading
					id="gov-compliance-answers"
					title={t("govOwnerAnswers", "Owner’s answers and AI check")}
				/>
				<AdminAiActAssessmentCard appId={appId} />
			</section>
			<section
				aria-labelledby="gov-compliance-record"
				className="flex flex-col gap-3"
			>
				<SectionHeading
					id="gov-compliance-record"
					title={t("govFullRecord", "Full assessment record")}
					note={t(
						"govFullRecordNote",
						"Edit the answers, the responsible person and the models on the owner’s behalf.",
					)}
				>
					<Button
						variant="outline"
						size="sm"
						className="ml-auto"
						aria-expanded={showRecord}
						aria-controls="gov-compliance-record-body"
						onClick={() => setShowRecord((open) => !open)}
					>
						{showRecord
							? t("govHideFullRecord", "Hide the record")
							: t("govShowFullRecord", "Open the record")}
					</Button>
				</SectionHeading>
				{showRecord ? (
					<div id="gov-compliance-record-body">
						<AdminAiActAssessmentDetail appId={appId} />
					</div>
				) : null}
			</section>
		</div>
	);
}
