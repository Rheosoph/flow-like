"use client";

import { useTranslation } from "@flow-like/locales";
import { useMutation } from "@tanstack/react-query";
import { Download } from "lucide-react";
import Link from "next/link";
import { type ReactNode, useCallback, useMemo, useState } from "react";
import { toast } from "sonner";
import { useInvoke } from "../../../../hooks/use-invoke";
import { cn } from "../../../../lib/utils";
import { useBackend } from "../../../../state/backend-state";
import { Button } from "../../../ui/button";
import { Skeleton } from "../../../ui/skeleton";
import {
	Table,
	TableBody,
	TableCell,
	TableHead,
	TableHeader,
	TableRow,
} from "../../../ui/table";
import { QueryErrorState } from "../admin-usage-shared";
import { useGovAiAct } from "./api";
import { AssessmentStatusChip, DutyChip, RiskChip } from "./chips";
import {
	countDuties,
	dutyRank,
	firstOpenDuty,
	useDutyTitle,
} from "./compliance-duties";
import { govHref } from "./links";
import {
	ComplianceNav,
	GovCard,
	type GovComplianceSection,
	GovernanceShell,
} from "./shell";
import type { GovAiActOverview, GovAiActSystem, GovDutyStatus } from "./types";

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

function triggerDownload(filename: string, content: string, type: string) {
	const blob = new Blob([content], { type });
	const url = URL.createObjectURL(blob);
	const anchor = document.createElement("a");
	anchor.href = url;
	anchor.download = filename;
	document.body.appendChild(anchor);
	anchor.click();
	document.body.removeChild(anchor);
	URL.revokeObjectURL(url);
}

function csvField(value: unknown) {
	const text = value === null || value === undefined ? "" : String(value);
	return `"${text.replace(/"/g, '""')}"`;
}

function registerCsv(rows: readonly Record<string, unknown>[]) {
	return [
		REGISTER_COLUMNS.join(","),
		...rows.map((row) =>
			REGISTER_COLUMNS.map((column) => csvField(row[column])).join(","),
		),
	].join("\n");
}

/**
 * Downloads the AI system register as CSV. The export endpoint is read as JSON
 * because the API client parses every body; the CSV is built with the server's columns.
 */
export function useAiRegisterExport() {
	const { t } = useTranslation("admin");
	const backend = useBackend();
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
	);
	return useMutation<void, Error, void>({
		mutationFn: async () => {
			if (!profile.data)
				throw new Error(
					t("govProfileNotLoaded", "Your profile is still loading."),
				);
			const rows = await backend.apiState.get<unknown>(
				profile.data,
				"admin/ai-act/inventory/export?format=json",
			);
			const list = Array.isArray(rows)
				? (rows as Record<string, unknown>[])
				: [];
			const day = new Date().toISOString().slice(0, 10);
			triggerDownload(
				`ai-system-register-${day}.csv`,
				registerCsv(list),
				"text/csv",
			);
		},
		onError: (error) =>
			toast.error(
				t("govExportFailed", "Couldn’t export the register: {{message}}", {
					message: error.message,
				}),
			),
	});
}

/** "Compliance" title with the sub-page pills and optional actions on the right. */
export function ComplianceHeader({
	current,
	actions,
}: {
	current: GovComplianceSection;
	actions?: ReactNode;
}) {
	const { t } = useTranslation("admin");
	return (
		<div className="flex flex-wrap items-center gap-4">
			<h1 className="mr-2 text-2xl font-semibold tracking-tight">
				{t("govCompliance", "Compliance")}
			</h1>
			<ComplianceNav current={current} />
			{actions ? (
				<div className="ml-auto flex flex-wrap items-center gap-2">
					{actions}
				</div>
			) : null}
		</div>
	);
}

type SystemFilter = "all" | "high" | "not_assessed";
type RegisterView = "list" | "matrix";

const FILTERS: Record<
	Exclude<SystemFilter, "all">,
	(system: GovAiActSystem) => boolean
> = {
	high: (system) => system.risk === "high",
	not_assessed: (system) => system.risk === "not_assessed",
};

export function GovernanceAiActPage() {
	const { t } = useTranslation("admin");
	const aiAct = useGovAiAct();
	const exportRegister = useAiRegisterExport();
	const [filter, setFilter] = useState<SystemFilter>("all");
	const [view, setView] = useState<RegisterView>("list");

	const toggleFilter = useCallback((next: Exclude<SystemFilter, "all">) => {
		setFilter((current) => (current === next ? "all" : next));
		setView("list");
	}, []);
	const clearFilter = useCallback(() => setFilter("all"), []);

	const data = aiAct.data;
	const exportAction = data?.enabled ? (
		<Button
			variant="outline"
			onClick={() => exportRegister.mutate()}
			disabled={exportRegister.isPending}
		>
			<Download />
			{exportRegister.isPending
				? t("govExporting", "Exporting…")
				: t("govExportRegister", "Export register")}
		</Button>
	) : null;

	return (
		<GovernanceShell section="compliance">
			<ComplianceHeader current="ai_act" actions={exportAction} />
			{data ? (
				data.enabled ? (
					<AiActBody
						data={data}
						filter={filter}
						view={view}
						onToggleFilter={toggleFilter}
						onClearFilter={clearFilter}
						onViewChange={setView}
					/>
				) : (
					<ModuleOffCard />
				)
			) : aiAct.isError ? (
				<QueryErrorState
					message={t(
						"govAiActLoadFailed",
						"The EU AI Act overview couldn’t be loaded.",
					)}
					onRetry={() => void aiAct.refetch()}
					retrying={aiAct.isFetching}
				/>
			) : (
				<AiActSkeleton />
			)}
		</GovernanceShell>
	);
}

function ModuleOffCard() {
	const { t } = useTranslation("admin");
	return (
		<GovCard className="flex flex-col gap-1.5 p-6">
			<p className="text-sm font-medium">
				{t("govAiActOff", "The EU AI Act module is turned off for this hub.")}
			</p>
			<p className="text-sm text-muted-foreground">
				{t("govAiActOffHint", "House rules still check every project.")}{" "}
				<Link
					href={govHref.policies()}
					className="font-medium text-primary hover:underline"
				>
					{t("govGoToPolicies", "Go to Policies")}
				</Link>
			</p>
		</GovCard>
	);
}

function AiActBody({
	data,
	filter,
	view,
	onToggleFilter,
	onClearFilter,
	onViewChange,
}: {
	data: GovAiActOverview;
	filter: SystemFilter;
	view: RegisterView;
	onToggleFilter: (filter: Exclude<SystemFilter, "all">) => void;
	onClearFilter: () => void;
	onViewChange: (view: RegisterView) => void;
}) {
	const { t } = useTranslation("admin");
	const { kpis } = data;
	return (
		<>
			<div className="grid grid-cols-[repeat(auto-fit,minmax(240px,1fr))] gap-3">
				<KpiCard
					label={t("govKpiHighRiskSystems", "High-risk systems")}
					value={kpis.highRisk}
					detail={t("govKpiHighRiskOpen", "{{n}} with open duties", {
						n: kpis.highRiskOpen,
					})}
					action={{
						label: t("govShow", "Show"),
						pressed: filter === "high",
						onClick: () => onToggleFilter("high"),
					}}
				/>
				<KpiCard
					label={t("govKpiNotAssessed", "Not assessed yet")}
					value={kpis.notAssessed}
					detail={t("govKpiNotAssessedDetail", "projects that use AI")}
					action={{
						label: t("govShow", "Show"),
						pressed: filter === "not_assessed",
						onClick: () => onToggleFilter("not_assessed"),
					}}
				/>
				<KpiCard
					label={t("govKpiAiProjects", "AI projects")}
					value={kpis.aiProjects}
					detail={t("govKpiAiProjectsDetail", "use AI or have an assessment")}
				/>
			</div>
			<div className="flex flex-wrap items-start gap-6">
				<SystemsCard
					systems={data.systems}
					filter={filter}
					view={view}
					onClearFilter={onClearFilter}
					onViewChange={onViewChange}
				/>
				<aside className="flex min-w-0 flex-[1_1_300px] flex-col gap-4">
					<TimelineCard />
				</aside>
			</div>
		</>
	);
}

function KpiCard({
	label,
	value,
	detail,
	action,
}: {
	label: string;
	value: number;
	detail: string;
	action?: { label: string; pressed: boolean; onClick: () => void };
}) {
	return (
		<GovCard className="flex items-center gap-3 px-[18px] py-4">
			<div className="min-w-0 flex-1">
				<div className="text-xs text-muted-foreground">{label}</div>
				<div className="mt-1 text-[26px] font-semibold leading-tight tabular-nums">
					{value}
				</div>
				<div className="mt-0.5 text-xs text-muted-foreground">{detail}</div>
			</div>
			{action ? (
				<Button
					variant={action.pressed ? "default" : "outline"}
					size="sm"
					aria-pressed={action.pressed}
					disabled={value === 0 && !action.pressed}
					onClick={action.onClick}
				>
					{action.label}
				</Button>
			) : null}
		</GovCard>
	);
}

function SystemsCard({
	systems,
	filter,
	view,
	onClearFilter,
	onViewChange,
}: {
	systems: GovAiActSystem[];
	filter: SystemFilter;
	view: RegisterView;
	onClearFilter: () => void;
	onViewChange: (view: RegisterView) => void;
}) {
	const { t } = useTranslation("admin");
	const visible = useMemo(
		() => (filter === "all" ? systems : systems.filter(FILTERS[filter])),
		[systems, filter],
	);
	return (
		<GovCard
			aria-labelledby="gov-ai-systems"
			className="min-w-0 flex-[999_1_640px]"
		>
			<div className="flex flex-wrap items-center gap-3 px-4 pt-4 pb-2.5">
				<h2 id="gov-ai-systems" className="text-[15px] font-semibold">
					{t("govAiSystems", "AI systems")}
				</h2>
				{view === "list" && filter !== "all" ? (
					<FilterNote filter={filter} onClear={onClearFilter} />
				) : null}
				<ViewToggle value={view} onChange={onViewChange} />
			</div>
			{systems.length === 0 ? (
				<p className="px-4 pb-6 pt-2 text-sm text-muted-foreground">
					{t(
						"govAiSystemsEmpty",
						"No project uses AI yet. Projects show up here once a board calls a model or an owner fills in an assessment.",
					)}
				</p>
			) : view === "list" ? (
				<SystemList systems={visible} onClearFilter={onClearFilter} />
			) : (
				<DutyMatrix systems={systems} />
			)}
		</GovCard>
	);
}

function FilterNote({
	filter,
	onClear,
}: {
	filter: Exclude<SystemFilter, "all">;
	onClear: () => void;
}) {
	const { t } = useTranslation("admin");
	const label =
		filter === "high"
			? t("govFilterHighRisk", "Showing high-risk systems")
			: t("govFilterNotAssessed", "Showing systems not assessed yet");
	return (
		<span className="inline-flex items-center gap-2 text-xs text-muted-foreground">
			{label}
			<button
				type="button"
				onClick={onClear}
				className="font-medium text-primary hover:underline"
			>
				{t("govShowAllItems", "Show all")}
			</button>
		</span>
	);
}

function ViewToggle({
	value,
	onChange,
}: {
	value: RegisterView;
	onChange: (view: RegisterView) => void;
}) {
	const { t } = useTranslation("admin");
	const options: { id: RegisterView; label: string }[] = [
		{ id: "list", label: t("govViewList", "List") },
		{ id: "matrix", label: t("govViewDuties", "Duties by system") },
	];
	return (
		<fieldset className="ml-auto flex min-w-0 overflow-hidden rounded-lg border">
			<legend className="sr-only">{t("govView", "View")}</legend>
			{options.map((option) => (
				<button
					key={option.id}
					type="button"
					aria-pressed={value === option.id}
					onClick={() => onChange(option.id)}
					className={cn(
						"h-8 px-3 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground",
						value === option.id &&
							"bg-foreground text-background hover:text-background",
					)}
				>
					{option.label}
				</button>
			))}
		</fieldset>
	);
}

const CELL = "px-3.5 py-3";
const HEAD = "px-3.5 text-xs font-medium text-muted-foreground";

function SystemList({
	systems,
	onClearFilter,
}: {
	systems: GovAiActSystem[];
	onClearFilter: () => void;
}) {
	const { t } = useTranslation("admin");
	if (systems.length === 0)
		return (
			<p className="px-4 pb-6 pt-2 text-sm text-muted-foreground">
				{t("govAiSystemsNoMatch", "No system matches this filter.")}{" "}
				<button
					type="button"
					onClick={onClearFilter}
					className="font-medium text-primary hover:underline"
				>
					{t("govShowAllItems", "Show all")}
				</button>
			</p>
		);
	return (
		<Table className="min-w-[700px]">
			<TableHeader>
				<TableRow className="hover:bg-transparent">
					<TableHead className={HEAD}>{t("govColSystem", "System")}</TableHead>
					<TableHead className={HEAD}>{t("govColRisk", "Risk")}</TableHead>
					<TableHead className={HEAD}>{t("govColStatus", "Status")}</TableHead>
					<TableHead className={HEAD}>
						{t("govColDutiesDone", "Duties done")}
					</TableHead>
					<TableHead className={HEAD}>{t("govColNext", "Next")}</TableHead>
				</TableRow>
			</TableHeader>
			<TableBody>
				{systems.map((system) => (
					<SystemRow key={system.appId} system={system} />
				))}
			</TableBody>
		</Table>
	);
}

function SystemRow({ system }: { system: GovAiActSystem }) {
	const dutyTitle = useDutyTitle();
	const progress = useMemo(() => countDuties(system.duties), [system.duties]);
	const next = useMemo(() => firstOpenDuty(system.duties), [system.duties]);
	return (
		<TableRow>
			<TableCell className={CELL}>
				<Link
					href={govHref.project(system.appId, "compliance")}
					className="font-semibold text-foreground hover:underline"
				>
					{system.name}
				</Link>
			</TableCell>
			<TableCell className={CELL}>
				<RiskChip risk={system.risk} />
			</TableCell>
			<TableCell className={CELL}>
				<AssessmentStatusChip status={system.assessmentStatus} />
			</TableCell>
			<TableCell className={CELL}>
				<DutyProgress done={progress.done} total={progress.total} />
			</TableCell>
			<TableCell
				className={cn(
					CELL,
					"whitespace-normal",
					next ? "text-warning" : "text-muted-foreground",
				)}
			>
				{next ? dutyTitle(next.id) : "—"}
			</TableCell>
		</TableRow>
	);
}

function DutyProgress({ done, total }: { done: number; total: number }) {
	const { t } = useTranslation("admin");
	if (total === 0) return <span className="text-muted-foreground">—</span>;
	return (
		<span className="inline-flex items-center gap-2">
			<span
				aria-hidden="true"
				className="inline-block h-1.5 w-20 overflow-hidden rounded-full bg-muted"
			>
				<span
					className={cn(
						"block h-full",
						done === total ? "bg-good-solid" : "bg-warning-solid",
					)}
					style={{ width: `${Math.round((done / total) * 100)}%` }}
				/>
			</span>
			<span className="text-xs tabular-nums text-muted-foreground">
				{t("govDutiesDoneOf", "{{done}} of {{total}}", { done, total })}
			</span>
		</span>
	);
}

const STATUS_RANK: Record<GovDutyStatus, number> = {
	not_needed: 0,
	platform: 1,
	done: 2,
	untracked: 3,
	todo: 4,
};

interface MatrixColumn {
	key: string;
	label: string;
	href: string | null;
	statuses: Map<string, GovDutyStatus>;
}

function statusMap(systems: readonly GovAiActSystem[]) {
	const statuses = new Map<string, GovDutyStatus>();
	for (const system of systems) {
		for (const duty of system.duties) {
			const current = statuses.get(duty.id);
			if (!current || STATUS_RANK[duty.status] > STATUS_RANK[current])
				statuses.set(duty.id, duty.status);
		}
	}
	return statuses;
}

function useDutyMatrix(systems: readonly GovAiActSystem[]) {
	const { t } = useTranslation("admin");
	return useMemo(() => {
		const high = systems.filter((system) => system.risk === "high");
		const limited = systems.filter((system) => system.risk === "limited");
		const articles = new Map<string, string>();
		for (const system of [...high, ...limited]) {
			for (const duty of system.duties) {
				if (!articles.has(duty.id)) articles.set(duty.id, duty.article);
			}
		}
		const dutyIds = [...articles.keys()].sort(
			(a, b) => dutyRank(a) - dutyRank(b) || a.localeCompare(b),
		);
		const columns: MatrixColumn[] = high.map((system) => ({
			key: system.appId,
			label: system.name,
			href: govHref.project(system.appId, "compliance"),
			statuses: statusMap([system]),
		}));
		if (limited.length > 0)
			columns.push({
				key: "limited",
				label: t("govLimitedColumn", "{{n}} limited-risk", {
					n: limited.length,
				}),
				href: null,
				statuses: statusMap(limited),
			});
		return { dutyIds, articles, columns };
	}, [systems, t]);
}

function DutyMatrix({ systems }: { systems: GovAiActSystem[] }) {
	const { t } = useTranslation("admin");
	const dutyTitle = useDutyTitle();
	const { dutyIds, articles, columns } = useDutyMatrix(systems);
	if (columns.length === 0 || dutyIds.length === 0)
		return (
			<p className="px-4 pb-6 pt-2 text-sm text-muted-foreground">
				{t(
					"govDutyMatrixEmpty",
					"No high-risk or limited-risk systems yet, so there are no duties to compare.",
				)}
			</p>
		);
	return (
		<Table className="min-w-[700px]">
			<TableHeader>
				<TableRow className="hover:bg-transparent">
					<TableHead className={HEAD}>{t("govColDuty", "Duty")}</TableHead>
					{columns.map((column) => (
						<TableHead key={column.key} className={cn(HEAD, "text-center")}>
							{column.href ? (
								<Link
									href={column.href}
									className="text-foreground hover:underline"
								>
									{column.label}
								</Link>
							) : (
								column.label
							)}
						</TableHead>
					))}
				</TableRow>
			</TableHeader>
			<TableBody>
				{dutyIds.map((dutyId) => (
					<TableRow key={dutyId}>
						<TableCell className={cn(CELL, "whitespace-normal")}>
							{dutyTitle(dutyId)}{" "}
							<span className="text-xs text-muted-foreground">
								{articles.get(dutyId)}
							</span>
						</TableCell>
						{columns.map((column) => (
							<TableCell key={column.key} className={cn(CELL, "text-center")}>
								<MatrixCell status={column.statuses.get(dutyId) ?? null} />
							</TableCell>
						))}
					</TableRow>
				))}
			</TableBody>
		</Table>
	);
}

function MatrixCell({ status }: { status: GovDutyStatus | null }) {
	const { t } = useTranslation("admin");
	if (!status || status === "not_needed")
		return (
			<>
				<span aria-hidden="true" className="text-muted-foreground/60">
					—
				</span>
				<span className="sr-only">{t("govDutyNotNeeded", "Not needed")}</span>
			</>
		);
	return <DutyChip status={status} />;
}

function TimelineCard() {
	const { t, i18n } = useTranslation("admin");
	const milestones = useMemo(() => {
		const now = Date.now();
		const format = new Intl.DateTimeFormat(i18n.language, {
			month: "short",
			year: "numeric",
			timeZone: "UTC",
		});
		return [
			{
				at: "2025-02-02",
				text: t("govMilestone2025Feb", "banned practices and AI literacy"),
			},
			{
				at: "2025-08-02",
				text: t("govMilestone2025Aug", "general-purpose model rules"),
			},
			{
				at: "2026-08-02",
				text: t("govMilestone2026Aug", "high-risk (Annex III) and AI notices"),
			},
			{
				at: "2027-08-02",
				text: t("govMilestone2027Aug", "high-risk in regulated products"),
			},
		].map((milestone) => {
			const date = new Date(`${milestone.at}T00:00:00Z`);
			return {
				...milestone,
				label: format.format(date),
				applies: date.getTime() <= now,
			};
		});
	}, [t, i18n.language]);

	return (
		<GovCard aria-labelledby="gov-ai-act-timeline" className="px-5 py-[18px]">
			<h2 id="gov-ai-act-timeline" className="text-[15px] font-semibold">
				{t("govWhatAppliesWhen", "What applies when")}
			</h2>
			<ol className="mt-3 flex flex-col gap-2.5">
				{milestones.map((milestone) => (
					<li key={milestone.at} className="flex gap-2.5 text-sm leading-snug">
						<span
							aria-hidden="true"
							className={cn(
								"mt-[5px] size-2 flex-none rounded-full",
								milestone.applies ? "bg-good-solid" : "bg-muted-foreground/30",
							)}
						/>
						<span>
							<b className="font-semibold">{milestone.label}</b> ·{" "}
							{milestone.text}
							<span className="sr-only">
								{milestone.applies
									? t("govMilestoneApplies", "(applies now)")
									: t("govMilestoneUpcoming", "(upcoming)")}
							</span>
						</span>
					</li>
				))}
			</ol>
			<p className="mt-3 text-xs leading-relaxed text-muted-foreground">
				{t(
					"govOmnibusNote",
					"A proposed EU amendment (Digital Omnibus) may move the high-risk dates.",
				)}
			</p>
		</GovCard>
	);
}

function AiActSkeleton() {
	return (
		<>
			<div className="grid grid-cols-[repeat(auto-fit,minmax(240px,1fr))] gap-3">
				{[0, 1, 2].map((index) => (
					<Skeleton key={index} className="h-[98px] rounded-xl" />
				))}
			</div>
			<div className="flex flex-wrap items-start gap-6">
				<GovCard className="flex min-w-0 flex-[999_1_640px] flex-col gap-3 p-4">
					<Skeleton className="h-5 w-32" />
					{[0, 1, 2, 3, 4].map((index) => (
						<Skeleton key={index} className="h-9 w-full" />
					))}
				</GovCard>
				<Skeleton className="h-52 min-w-0 flex-[1_1_300px] rounded-xl" />
			</div>
		</>
	);
}
