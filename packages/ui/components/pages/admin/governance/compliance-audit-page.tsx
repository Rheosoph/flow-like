"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery } from "@tanstack/react-query";
import { Download } from "lucide-react";
import Link from "next/link";
import { useCallback, useMemo, useState } from "react";
import { useInvoke } from "../../../../hooks/use-invoke";
import { cn } from "../../../../lib/utils";
import { useBackend } from "../../../../state/backend-state";
import { Button } from "../../../ui/button";
import { RelativeTime } from "../../../ui/relative-time";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../../../ui/select";
import { Skeleton } from "../../../ui/skeleton";
import { QueryErrorState } from "../admin-usage-shared";
import { useGovActivity, useGovOverview } from "./api";
import {
	ComplianceHeader,
	useAiRegisterExport,
} from "./compliance-ai-act-page";
import { govHref } from "./links";
import { GovCard, GovernanceShell } from "./shell";
import type { GovActivityEntry } from "./types";

type ActivityCategory = GovActivityEntry["category"] | "all";

const CATEGORIES: readonly ActivityCategory[] = [
	"all",
	"decisions",
	"assessments",
	"publishing",
	"models",
	"other",
];

/** The fields of the audit chain report (`GET /audit/verify`) this page reads. */
interface AuditChainReport {
	valid: boolean;
	problem: string | null;
	pending_invalid: number;
	empty: boolean;
	held: boolean;
}

/** Verifies the platform audit chain; needs the Admin global permission, so a 403 hides the strip. */
function usePlatformAuditCheck() {
	const backend = useBackend();
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
	);
	return useQuery<AuditChainReport>({
		queryKey: ["admin", "audit", "verify", "platform"],
		queryFn: async () => {
			if (!profile.data) throw new Error("Profile not loaded");
			return backend.apiState.get<AuditChainReport>(
				profile.data,
				"audit/verify",
			);
		},
		enabled: !!profile.data,
		staleTime: 5 * 60_000,
		retry: false,
		refetchOnWindowFocus: false,
	});
}

export function GovernanceAuditPage() {
	const overview = useGovOverview();
	const aiActOn = overview.data?.aiActEnabled === true;
	return (
		<GovernanceShell section="compliance">
			<ComplianceHeader current="audit" />
			<AuditTrailStrip />
			<div className="flex flex-wrap items-start gap-6">
				<ActivityCard />
				{aiActOn ? <ExportsColumn /> : null}
			</div>
		</GovernanceShell>
	);
}

function AuditTrailStrip() {
	const { t } = useTranslation("admin");
	const check = usePlatformAuditCheck();
	if (check.isError) return null;
	const report = check.data;
	const broken =
		!!report && (!report.valid || report.held || report.pending_invalid > 0);
	return (
		<GovCard className="flex flex-wrap items-center gap-x-8 gap-y-2 px-5 py-4">
			<div className="min-w-[200px]">
				<div className="text-xs text-muted-foreground">
					{t("govAuditTrail", "Audit trail")}
				</div>
				{!report ? (
					<>
						<Skeleton className="mt-1.5 h-5 w-24" />
						<Skeleton className="mt-1.5 h-3.5 w-36" />
					</>
				) : (
					<>
						<div
							className={cn(
								"mt-1 text-base font-semibold",
								broken
									? "text-critical"
									: report.empty
										? "text-muted-foreground"
										: "text-good",
							)}
						>
							{broken
								? t("govAuditBroken", "Problem found")
								: report.empty
									? t("govAuditEmpty", "Nothing recorded yet")
									: t("govAuditIntact", "Intact")}
						</div>
						<div className="mt-0.5 text-xs text-muted-foreground">
							{broken ? (
								(report.problem ??
								t("govAuditBrokenDetail", "A record or seal failed its check."))
							) : (
								<>
									{t("govAuditChecked", "checked")}{" "}
									<RelativeTime value={new Date(check.dataUpdatedAt)} />
								</>
							)}
						</div>
					</>
				)}
			</div>
			<p className="min-w-0 flex-[1_1_320px] text-sm text-muted-foreground">
				{t(
					"govAuditTrailHint",
					"Every change is sealed and signed, so an edit after the fact shows up here.",
				)}
			</p>
		</GovCard>
	);
}

function ActivityCard() {
	const { t } = useTranslation("admin");
	const [category, setCategory] = useState<ActivityCategory>("all");
	const [cursors, setCursors] = useState<(string | null)[]>([null]);

	const labels = useMemo<Record<ActivityCategory, string>>(
		() => ({
			all: t("govActivityAll", "All activity"),
			decisions: t("govActivityDecisions", "Decisions"),
			assessments: t("govActivityAssessments", "Assessments"),
			publishing: t("govActivityPublishing", "Publishing"),
			models: t("govActivityModels", "Models"),
			other: t("govActivityOther", "Other"),
		}),
		[t],
	);

	const changeCategory = useCallback((value: string) => {
		setCategory(CATEGORIES.find((option) => option === value) ?? "all");
		setCursors([null]);
	}, []);

	const loadMore = useCallback((cursor: string) => {
		setCursors((current) =>
			current.includes(cursor) ? current : [...current, cursor],
		);
	}, []);

	return (
		<GovCard
			aria-labelledby="gov-activity"
			className="min-w-0 flex-[999_1_600px]"
		>
			<div className="flex flex-wrap items-center gap-2.5 px-5 pt-4 pb-2.5">
				<h2 id="gov-activity" className="text-[15px] font-semibold">
					{t("govActivity", "Activity")}
				</h2>
				<Select value={category} onValueChange={changeCategory}>
					<SelectTrigger
						size="sm"
						aria-label={t("govActivityShow", "Show")}
						className="ml-auto min-w-[160px]"
					>
						<SelectValue />
					</SelectTrigger>
					<SelectContent>
						{CATEGORIES.map((option) => (
							<SelectItem key={option} value={option}>
								{labels[option]}
							</SelectItem>
						))}
					</SelectContent>
				</Select>
			</div>
			<ul>
				{cursors.map((cursor, index) => (
					<ActivityPage
						key={`${category}:${cursor ?? ""}`}
						category={category}
						cursor={cursor}
						first={index === 0}
						last={index === cursors.length - 1}
						onLoadMore={loadMore}
					/>
				))}
			</ul>
		</GovCard>
	);
}

function ActivityPage({
	category,
	cursor,
	first,
	last,
	onLoadMore,
}: {
	category: ActivityCategory;
	cursor: string | null;
	first: boolean;
	last: boolean;
	onLoadMore: (cursor: string) => void;
}) {
	const { t } = useTranslation("admin");
	const page = useGovActivity(category, cursor);

	if (!page.data) {
		if (page.isError)
			return (
				<li className="border-t px-5 py-3">
					<QueryErrorState
						message={t(
							"govActivityLoadFailed",
							"The activity couldn’t be loaded.",
						)}
						onRetry={() => void page.refetch()}
						retrying={page.isFetching}
					/>
				</li>
			);
		return <ActivitySkeletonRows />;
	}

	const { items, nextCursor } = page.data;
	return (
		<>
			{first && items.length === 0 ? (
				<li className="border-t px-5 py-8 text-center text-sm text-muted-foreground">
					{category === "all"
						? t(
								"govActivityEmpty",
								"Nothing recorded yet. Review decisions, model changes and publishing show up here.",
							)
						: t(
								"govActivityEmptyCategory",
								"Nothing recorded in this category yet.",
							)}
				</li>
			) : null}
			{items.map((entry) => (
				<ActivityRow key={entry.id} entry={entry} />
			))}
			{last && nextCursor ? (
				<li className="border-t px-5 py-3">
					<Button
						variant="outline"
						size="sm"
						onClick={() => onLoadMore(nextCursor)}
					>
						{t("govLoadMore", "Load more")}
					</Button>
				</li>
			) : null}
		</>
	);
}

function detailText(entry: GovActivityEntry, key: string) {
	const value = entry.details?.[key];
	return typeof value === "string" && value.trim() ? value.trim() : null;
}

interface ActivitySentence {
	text: string;
	raw: boolean;
}

function useActivitySentence() {
	const { t } = useTranslation("admin");
	return useCallback(
		(entry: GovActivityEntry): ActivitySentence => {
			const said = (text: string) => ({ text, raw: false });
			switch (entry.action) {
				case "admin.governance.decision": {
					const title = detailText(entry, "title");
					switch (detailText(entry, "outcome")) {
						case "approve":
							return said(
								title
									? t("govActApprovedTitle", "approved {{title}}", { title })
									: t("govActApproved", "approved a review"),
							);
						case "send_back":
							return said(
								title
									? t("govActSentBackTitle", "sent {{title}} back", { title })
									: t("govActSentBack", "sent a review back"),
							);
						case "reject":
							return said(
								title
									? t("govActRejectedTitle", "rejected {{title}}", { title })
									: t("govActRejected", "rejected a review"),
							);
						case "hold":
							return said(
								title
									? t("govActHeldTitle", "put {{title}} on hold", { title })
									: t("govActHeld", "put a review on hold"),
							);
						default:
							return said(
								title
									? t("govActDecidedTitle", "decided a review: {{title}}", {
											title,
										})
									: t("govActDecided", "decided a review"),
							);
					}
				}
				case "admin.publication.review":
					return said(
						t("govActPublicationReview", "reviewed a publication request"),
					);
				case "admin.interface.approval":
					if (typeof entry.details?.approved !== "boolean")
						return { text: entry.action, raw: true };
					return said(
						entry.details.approved
							? t(
									"govActInterfaceApproved",
									"approved interface permissions for everyone",
								)
							: t("govActInterfaceRevoked", "revoked interface approval"),
					);
				case "admin.model.upsert":
				case "admin.model.approval": {
					const model = detailText(entry, "model") ?? entry.resourceId.trim();
					return said(
						model
							? t(
									"govActModelApprovalOf",
									"changed the approval of {{model}}",
									{
										model,
									},
								)
							: t("govActModelApproval", "changed a model’s approval"),
					);
				}
				default:
					return { text: entry.action, raw: true };
			}
		},
		[t],
	);
}

function ActivityRow({ entry }: { entry: GovActivityEntry }) {
	const { t } = useTranslation("admin");
	const sentence = useActivitySentence()(entry);
	return (
		<li className="flex flex-wrap items-baseline gap-x-3 gap-y-1 border-t px-5 py-3">
			<RelativeTime
				value={entry.at}
				className="w-24 flex-none text-xs text-muted-foreground"
			/>
			<span className="min-w-0 flex-[1_1_340px] text-sm leading-relaxed">
				<b className="font-semibold">
					{entry.actorName ?? t("govSomeone", "Someone")}
				</b>{" "}
				{sentence.raw ? (
					<code className="rounded bg-muted px-1 py-0.5 font-mono text-xs">
						{sentence.text}
					</code>
				) : (
					sentence.text
				)}
				{entry.appId ? (
					<>
						{" · "}
						<Link
							href={govHref.project(entry.appId)}
							className="font-medium text-primary hover:underline"
						>
							{entry.appName ?? t("govAProject", "a project")}
						</Link>
					</>
				) : null}
			</span>
		</li>
	);
}

function ActivitySkeletonRows() {
	return (
		<>
			{[0, 1, 2, 3, 4].map((index) => (
				<li key={index} className="flex gap-3 border-t px-5 py-3">
					<Skeleton className="h-4 w-20" />
					<Skeleton className="h-4 flex-1" />
				</li>
			))}
		</>
	);
}

function ExportsColumn() {
	const { t } = useTranslation("admin");
	const exportRegister = useAiRegisterExport();
	return (
		<aside
			aria-labelledby="gov-exports"
			className="flex min-w-0 flex-[1_1_300px] flex-col gap-3"
		>
			<h2 id="gov-exports" className="text-[15px] font-semibold">
				{t("govExports", "Exports")}
			</h2>
			<GovCard className="flex items-center gap-3 px-4 py-3.5">
				<div className="min-w-0 flex-1">
					<div className="text-sm font-semibold">
						{t("govExportRegisterTitle", "AI system register")}
					</div>
					<div className="mt-0.5 text-xs leading-relaxed text-muted-foreground">
						{t(
							"govExportRegisterDetail",
							"All projects with risk, status and scores · CSV",
						)}
					</div>
				</div>
				<Button
					variant="outline"
					size="sm"
					onClick={() => exportRegister.mutate()}
					disabled={exportRegister.isPending}
				>
					<Download />
					{exportRegister.isPending
						? t("govExporting", "Exporting…")
						: t("govExport", "Export")}
				</Button>
			</GovCard>
		</aside>
	);
}
