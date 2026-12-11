"use client";

import { useTranslation } from "@flow-like/locales";
import { useMutation } from "@tanstack/react-query";
import { Download } from "lucide-react";
import Link from "next/link";
import { type ReactNode, useMemo, useState } from "react";
import { toast } from "sonner";
import { useInvoke } from "../../../../hooks/use-invoke";
import { cn } from "../../../../lib/utils";
import { useBackend } from "../../../../state/backend-state";
import { Button } from "../../../ui/button";
import { RelativeTime } from "../../../ui/relative-time";
import { Skeleton } from "../../../ui/skeleton";
import { QueryErrorState } from "../admin-usage-shared";
import { useGovOverview } from "./api";
import { SEVERITY_DOT } from "./chips";
import { govHref } from "./links";
import {
	GOV_INBOX_ID,
	Headline,
	IssueRow,
	KpiGrid,
	ReviewQueue,
	RiskBreakdown,
	useSeverityLabel,
} from "./overview-parts";
import { GovCard, GovPageHeader, GovernanceShell } from "./shell";
import type { GovIssue, GovOverview, GovSeverity } from "./types";

const INBOX_PREVIEW = 8;
const SEVERITIES: readonly GovSeverity[] = ["blocking", "action", "upcoming"];
const REGISTER_COLUMNS = [
	"appId",
	"appName",
	"riskCategory",
	"status",
	"conformityScore",
	"conformityBand",
	"securityScore",
	"privacyScore",
	"worstScore",
	"modelCount",
	"unvettedModelCount",
	"driftCount",
	"updatedAt",
] as const;

export function GovernanceOverviewPage() {
	const { t } = useTranslation("admin");
	const overview = useGovOverview();

	let body: ReactNode;
	if (overview.data) body = <OverviewContent data={overview.data} />;
	else if (overview.isError)
		body = (
			<QueryErrorState
				message={t(
					"govOverviewError",
					"The governance overview could not be loaded: {{message}}",
					{
						message: overview.error.message,
					},
				)}
				onRetry={() => void overview.refetch()}
				retrying={overview.isFetching}
			/>
		);
	else body = <OverviewSkeleton />;

	return <GovernanceShell section="overview">{body}</GovernanceShell>;
}

function OverviewContent({ data }: { data: GovOverview }) {
	const { t } = useTranslation("admin");
	return (
		<>
			<GovPageHeader
				title={
					<Headline blocking={data.kpis.blocking} action={data.kpis.action} />
				}
				description={
					<>
						{t("govProjectCount", "{{count}} projects", {
							count: data.projectCount,
							defaultValue_one: "{{count}} project",
						})}
						{" · "}
						{t("govChecked", "checked")} <RelativeTime value={data.checkedAt} />
					</>
				}
				actions={data.aiActEnabled ? <ExportRegisterButton /> : null}
			/>
			<KpiGrid data={data} />
			<div className="flex flex-wrap items-start gap-6">
				<Inbox issues={data.issues} />
				<aside className="flex min-w-0 flex-[1_1_300px] flex-col gap-4">
					<ReviewQueue
						reviews={data.reviews}
						waiting={data.kpis.waitingForReview}
					/>
					{data.aiActEnabled ? (
						<RiskBreakdown counts={data.riskCounts} />
					) : null}
				</aside>
			</div>
		</>
	);
}

function ExportRegisterButton() {
	const { t } = useTranslation("admin");
	const backend = useBackend();
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
	);
	const exportRegister = useMutation({
		mutationFn: async () => {
			if (!profile.data) throw new Error("Profile not loaded");
			const rows = await backend.apiState.get<Record<string, unknown>[]>(
				profile.data,
				"admin/ai-act/inventory/export?format=json",
			);
			triggerDownload("ai-system-register.csv", toCsv(rows), "text/csv");
		},
		onError: (error: Error) =>
			toast.error(
				t("govExportFailed", "Couldn’t export the register: {{message}}", {
					message: error.message,
				}),
			),
	});
	return (
		<Button
			variant="outline"
			disabled={exportRegister.isPending || !profile.data}
			onClick={() => exportRegister.mutate()}
		>
			<Download aria-hidden="true" />
			{t("govExportRegister", "Export register")}
		</Button>
	);
}

function toCsv(rows: Record<string, unknown>[]) {
	const cell = (value: unknown) => {
		const text = value === null || value === undefined ? "" : String(value);
		return `"${text.replace(/"/g, '""')}"`;
	};
	return [
		REGISTER_COLUMNS.join(","),
		...rows.map((row) =>
			REGISTER_COLUMNS.map((column) => cell(row[column])).join(","),
		),
	].join("\n");
}

function triggerDownload(filename: string, content: string, type: string) {
	const url = URL.createObjectURL(new Blob([content], { type }));
	const anchor = document.createElement("a");
	anchor.href = url;
	anchor.download = filename;
	document.body.appendChild(anchor);
	anchor.click();
	document.body.removeChild(anchor);
	URL.revokeObjectURL(url);
}

function Inbox({ issues }: { issues: GovIssue[] }) {
	const { t } = useTranslation("admin");
	const groups = useMemo(
		() =>
			SEVERITIES.map((severity) => ({
				severity,
				items: issues.filter((issue) => issue.severity === severity),
			})).filter((group) => group.items.length > 0),
		[issues],
	);
	return (
		<GovCard
			id={GOV_INBOX_ID}
			aria-labelledby="gov-inbox-title"
			className="min-w-0 flex-[999_1_600px] scroll-mt-6"
		>
			<div className="flex items-center gap-3 border-b px-5 py-4">
				<h2 id="gov-inbox-title" className="text-base font-semibold">
					{t("govInbox", "Inbox")}
				</h2>
			</div>
			{groups.length === 0 ? (
				<p className="px-5 py-10 text-center text-sm text-muted-foreground">
					{t(
						"govInboxEmpty",
						"Nothing needs attention. New issues show up here as soon as a check finds them.",
					)}
				</p>
			) : (
				groups.map((group) => (
					<InboxGroup
						key={group.severity}
						severity={group.severity}
						items={group.items}
					/>
				))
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

function InboxGroup({
	severity,
	items,
}: { severity: GovSeverity; items: GovIssue[] }) {
	const { t } = useTranslation("admin");
	const severityLabel = useSeverityLabel();
	const [expanded, setExpanded] = useState(false);
	const headingId = `gov-inbox-${severity}`;
	const visible = expanded ? items : items.slice(0, INBOX_PREVIEW);
	const hidden = items.length - visible.length;
	return (
		<div>
			<div className="flex items-center gap-2 px-5 pb-1.5 pt-3.5">
				<span
					aria-hidden="true"
					className={cn("size-2 rounded-full", SEVERITY_DOT[severity])}
				/>
				<h3 id={headingId} className="text-[13px] font-semibold">
					{severityLabel(severity)}
				</h3>
				<span className="text-xs text-muted-foreground">{items.length}</span>
			</div>
			<ul aria-labelledby={headingId}>
				{visible.map((issue) => (
					<IssueRow key={issue.id} issue={issue} />
				))}
			</ul>
			{hidden > 0 || expanded ? (
				<div className="border-t border-border/60 px-5 py-2">
					<Button
						variant="link"
						size="sm"
						className="h-7 px-0"
						aria-expanded={expanded}
						onClick={() => setExpanded((value) => !value)}
					>
						{expanded
							? t("govShowFewer", "Show fewer")
							: t("govShowAll", "Show all {{count}}", { count: items.length })}
					</Button>
				</div>
			) : null}
		</div>
	);
}

function OverviewSkeleton() {
	return (
		<div aria-busy="true" className="flex flex-col gap-6">
			<div className="space-y-2">
				<Skeleton className="h-8 w-96 max-w-full" />
				<Skeleton className="h-4 w-56" />
			</div>
			<div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
				{["a", "b", "c", "d"].map((key) => (
					<Skeleton key={key} className="h-[104px] rounded-xl" />
				))}
			</div>
			<div className="flex flex-wrap items-start gap-6">
				<Skeleton className="h-[420px] min-w-0 flex-[999_1_600px] rounded-xl" />
				<div className="flex min-w-0 flex-[1_1_300px] flex-col gap-4">
					<Skeleton className="h-40 rounded-xl" />
					<Skeleton className="h-48 rounded-xl" />
				</div>
			</div>
		</div>
	);
}
