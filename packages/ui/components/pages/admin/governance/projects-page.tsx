"use client";

import { useTranslation } from "@flow-like/locales";
import { ChevronLeft, ChevronRight, Search } from "lucide-react";
import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { cn } from "../../../../lib/utils";
import { Avatar, AvatarFallback, AvatarImage } from "../../../ui/avatar";
import { Button } from "../../../ui/button";
import { Input } from "../../../ui/input";
import { Skeleton } from "../../../ui/skeleton";
import {
	Table,
	TableBody,
	TableCell,
	TableHead,
	TableHeader,
	TableRow,
} from "../../../ui/table";
import {
	QueryErrorState,
	formatCost,
	formatCount,
} from "../admin-usage-shared";
import { useGovOverview, useGovProjects } from "./api";
import { MeterBar, ProjectStatusChip, RiskChip } from "./chips";
import { govHref } from "./links";
import { GovCard, GovPageHeader, GovernanceShell } from "./shell";
import type { GovProjectList, GovProjectRow, GovProjectView } from "./types";

const PAGE_SIZE = 50;
const SEARCH_DELAY_MS = 300;
const VIEWS: readonly GovProjectView[] = [
	"all",
	"needs_action",
	"high_risk",
	"not_assessed",
];
const AI_ACT_VIEWS: ReadonlySet<GovProjectView> = new Set([
	"high_risk",
	"not_assessed",
]);
const SKELETON_ROWS = ["a", "b", "c", "d", "e", "f"];

function parseView(value: string | null): GovProjectView {
	return VIEWS.find((view) => view === value) ?? "all";
}

function useProjectsUrlState() {
	const router = useRouter();
	const pathname = usePathname();
	const searchParams = useSearchParams();
	const view = parseView(searchParams.get("view"));
	const q = searchParams.get("q") ?? "";

	const update = useCallback(
		(next: { view?: GovProjectView; q?: string }) => {
			const params = new URLSearchParams(searchParams.toString());
			if (next.view !== undefined) {
				if (next.view === "all") params.delete("view");
				else params.set("view", next.view);
			}
			if (next.q !== undefined) {
				if (next.q) params.set("q", next.q);
				else params.delete("q");
			}
			const query = params.toString();
			router.replace(query ? `${pathname}?${query}` : pathname, {
				scroll: false,
			});
		},
		[router, pathname, searchParams],
	);

	return { view, q, update };
}

function useDebouncedSearch(q: string, onCommit: (value: string) => void) {
	const [search, setSearch] = useState(q);
	const committed = useRef(q);

	useEffect(() => {
		if (q === committed.current) return;
		committed.current = q;
		setSearch(q);
	}, [q]);

	useEffect(() => {
		const trimmed = search.trim();
		if (trimmed === committed.current) return;
		const timer = setTimeout(() => {
			committed.current = trimmed;
			onCommit(trimmed);
		}, SEARCH_DELAY_MS);
		return () => clearTimeout(timer);
	}, [search, onCommit]);

	return [search, setSearch] as const;
}

export function GovernanceProjectsPage() {
	const { t } = useTranslation("admin");
	const { view, q, update } = useProjectsUrlState();
	const aiActEnabled = useGovOverview().data?.aiActEnabled !== false;

	const commitSearch = useCallback(
		(value: string) => update({ q: value }),
		[update],
	);
	const [search, setSearch] = useDebouncedSearch(q, commitSearch);

	const filterKey = `${view}\u0000${q}`;
	const [paging, setPaging] = useState({ key: filterKey, page: 1 });
	const page = paging.key === filterKey ? paging.page : 1;
	const goToPage = useCallback(
		(next: number) => setPaging({ key: filterKey, page: next }),
		[filterKey],
	);

	const projects = useGovProjects({ view, q, page, pageSize: PAGE_SIZE });
	const filtered = view !== "all" || q !== "";

	const clearFilters = useCallback(() => {
		setSearch("");
		update({ view: "all", q: "" });
	}, [setSearch, update]);

	return (
		<GovernanceShell section="projects">
			<GovPageHeader
				title={t("govProjectsTitle", "Projects")}
				description={t(
					"govProjectsDescription",
					"Every app, what it uses and where it stands. Open one for the full picture.",
				)}
			/>
			<div className="flex flex-wrap items-center gap-2.5">
				<ViewPills
					current={view}
					counts={projects.data?.counts}
					aiActEnabled={aiActEnabled}
					onPick={(next) => update({ view: next })}
				/>
				<div className="relative ml-auto w-full sm:w-[260px]">
					<Search
						aria-hidden="true"
						className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground"
					/>
					<Input
						type="search"
						aria-label={t("govSearchProjects", "Search projects")}
						placeholder={t("govSearch", "Search")}
						value={search}
						onChange={(event) => setSearch(event.target.value)}
						className="bg-card pl-9"
					/>
				</div>
			</div>
			{projects.isError ? (
				<QueryErrorState
					message={t(
						"govProjectsError",
						"The project list could not be loaded: {{message}}",
						{
							message: projects.error.message,
						},
					)}
					onRetry={() => void projects.refetch()}
					retrying={projects.isFetching}
				/>
			) : null}
			{projects.data || projects.isPending ? (
				<GovCard className="overflow-hidden">
					<ProjectsTable
						data={projects.data}
						aiActEnabled={aiActEnabled}
						stale={projects.isPlaceholderData}
					/>
					{projects.data && projects.data.items.length === 0 ? (
						<EmptyProjects filtered={filtered} onClear={clearFilters} />
					) : null}
					{projects.data && projects.data.total > 0 ? (
						<Pagination data={projects.data} onPage={goToPage} />
					) : null}
				</GovCard>
			) : null}
		</GovernanceShell>
	);
}

function useViewLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(view: GovProjectView) =>
			({
				all: t("govViewAll", "All"),
				needs_action: t("govViewNeedsAction", "Needs action"),
				high_risk: t("govViewHighRisk", "High-risk"),
				not_assessed: t("govViewNotAssessed", "Not assessed"),
			})[view],
		[t],
	);
}

function ViewPills({
	current,
	counts,
	aiActEnabled,
	onPick,
}: {
	current: GovProjectView;
	counts: GovProjectList["counts"] | undefined;
	aiActEnabled: boolean;
	onPick: (view: GovProjectView) => void;
}) {
	const { t } = useTranslation("admin");
	const viewLabel = useViewLabel();
	const views = VIEWS.filter(
		(view) => aiActEnabled || !AI_ACT_VIEWS.has(view) || view === current,
	);
	return (
		<fieldset className="m-0 flex min-w-0 flex-wrap gap-1.5 border-0 p-0">
			<legend className="sr-only">{t("govViews", "Views")}</legend>
			{views.map((view) => {
				const active = view === current;
				return (
					<button
						key={view}
						type="button"
						aria-pressed={active}
						onClick={() => onPick(view)}
						className={cn(
							"inline-flex h-8 items-center gap-1 rounded-full border bg-card px-3 text-[13px] font-medium text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
							active &&
								"border-foreground bg-foreground text-background hover:text-background",
						)}
					>
						{viewLabel(view)}
						{counts ? (
							<span className="ml-1 tabular-nums opacity-65">
								{counts[view]}
							</span>
						) : null}
					</button>
				);
			})}
		</fieldset>
	);
}

function ProjectsTable({
	data,
	aiActEnabled,
	stale,
}: {
	data: GovProjectList | undefined;
	aiActEnabled: boolean;
	stale: boolean;
}) {
	const { t } = useTranslation("admin");
	const head = "h-10 px-3.5 text-xs font-medium text-muted-foreground";
	return (
		<Table
			className={cn("min-w-[900px] transition-opacity", stale && "opacity-60")}
			aria-busy={!data || stale}
		>
			<TableHeader>
				<TableRow className="hover:bg-transparent">
					<TableHead className={head}>
						{t("govColProject", "Project")}
					</TableHead>
					{aiActEnabled ? (
						<TableHead className={head}>{t("govColRisk", "Risk")}</TableHead>
					) : null}
					<TableHead className={head}>{t("govColStatus", "Status")}</TableHead>
					<TableHead className={head}>{t("govColModels", "Models")}</TableHead>
					<TableHead className={cn(head, "text-right")}>
						{t("govColPeople", "People")}
					</TableHead>
					<TableHead className={head}>
						{t("govColSpend", "Spend · 30 d")}
					</TableHead>
					<TableHead className={head}>
						{t("govColLastReview", "Last review")}
					</TableHead>
				</TableRow>
			</TableHeader>
			<TableBody>
				{data
					? data.items.map((row) => (
							<ProjectRow
								key={row.appId}
								row={row}
								aiActEnabled={aiActEnabled}
							/>
						))
					: SKELETON_ROWS.map((key) => (
							<SkeletonRow key={key} columns={aiActEnabled ? 7 : 6} />
						))}
			</TableBody>
		</Table>
	);
}

function SkeletonRow({ columns }: { columns: number }) {
	return (
		<TableRow className="hover:bg-transparent">
			{Array.from({ length: columns }, (_, index) => (
				// biome-ignore lint/suspicious/noArrayIndexKey: fixed placeholder cells
				<TableCell key={index} className="px-3.5 py-3">
					<Skeleton className={cn("h-4", index === 0 ? "w-40" : "w-16")} />
				</TableCell>
			))}
		</TableRow>
	);
}

function ProjectRow({
	row,
	aiActEnabled,
}: { row: GovProjectRow; aiActEnabled: boolean }) {
	const cell = "px-3.5 py-3 text-[13px]";
	return (
		<TableRow>
			<TableCell className={cell}>
				<div className="flex items-center gap-2.5">
					{row.icon ? (
						<Avatar className="size-6 rounded-md">
							<AvatarImage src={row.icon} alt="" />
							<AvatarFallback className="rounded-md text-[10px]">
								{row.name.slice(0, 1).toUpperCase()}
							</AvatarFallback>
						</Avatar>
					) : null}
					<div className="min-w-0">
						<Link
							href={govHref.project(row.appId)}
							className="font-semibold text-foreground hover:underline"
						>
							{row.name}
						</Link>
						{row.ownerName ? (
							<div className="mt-0.5 text-xs text-muted-foreground">
								{row.ownerName}
							</div>
						) : null}
					</div>
				</div>
			</TableCell>
			{aiActEnabled ? (
				<TableCell className={cell}>
					<RiskChip risk={row.risk} />
				</TableCell>
			) : null}
			<TableCell className={cell}>
				<ProjectStatusChip row={row} />
			</TableCell>
			<TableCell className={cn(cell, "text-foreground/80")}>
				<ModelsSummary row={row} />
			</TableCell>
			<TableCell className={cn(cell, "text-right tabular-nums")}>
				{formatCount(row.people)}
			</TableCell>
			<TableCell className={cell}>
				<SpendCell row={row} />
			</TableCell>
			<TableCell className={cn(cell, "text-muted-foreground")}>
				<LastReview row={row} />
			</TableCell>
		</TableRow>
	);
}

function ModelsSummary({ row }: { row: GovProjectRow }) {
	const { t } = useTranslation("admin");
	if (row.dynamicModel)
		return <>{t("govModelsRuntime", "picked at run time")}</>;
	const first = row.models[0];
	if (!first) return <>—</>;
	const more = Math.max(row.modelCount, row.models.length) - 1;
	if (more <= 0) return <>{first}</>;
	return (
		<>
			{t("govModelsMore", "{{model}} +{{count}} more", {
				model: first,
				count: more,
			})}
		</>
	);
}

function SpendCell({ row }: { row: GovProjectRow }) {
	const { t } = useTranslation("admin");
	const percent = row.budgetMicros
		? (row.monthSpendMicros / row.budgetMicros) * 100
		: null;
	return (
		<span className="inline-flex items-center gap-2.5">
			<span className="min-w-[64px] text-right tabular-nums">
				{formatCost(row.spend30dMicros)}
			</span>
			{percent !== null ? (
				<MeterBar
					percent={percent}
					label={t("govBudgetUsed", "{{percent}}% of the monthly budget", {
						percent: Math.round(percent),
					})}
				/>
			) : null}
		</span>
	);
}

function LastReview({ row }: { row: GovProjectRow }) {
	const { t } = useTranslation("admin");
	const formatted = useMemo(
		() => formatShortDate(row.lastReviewAt),
		[row.lastReviewAt],
	);
	if (row.inReview) return <>{t("govInReviewLower", "in review")}</>;
	if (!row.lastReviewAt || !formatted) return <>—</>;
	return <time dateTime={row.lastReviewAt}>{formatted}</time>;
}

function formatShortDate(value: string | null) {
	if (!value) return null;
	const date = new Date(value);
	if (Number.isNaN(date.getTime())) return null;
	const sameYear = date.getFullYear() === new Date().getFullYear();
	return date.toLocaleDateString(undefined, {
		day: "numeric",
		month: "short",
		...(sameYear ? {} : { year: "numeric" }),
	});
}

function EmptyProjects({
	filtered,
	onClear,
}: { filtered: boolean; onClear: () => void }) {
	const { t } = useTranslation("admin");
	return (
		<div className="flex flex-col items-center gap-3 px-6 py-12 text-center">
			<p className="text-sm text-muted-foreground">
				{filtered
					? t(
							"govProjectsEmptyFiltered",
							"No projects match this view. Try another view or clear the search.",
						)
					: t(
							"govProjectsEmpty",
							"No projects yet. Apps show up here as soon as someone creates one.",
						)}
			</p>
			{filtered ? (
				<Button variant="outline" size="sm" onClick={onClear}>
					{t("govClearFilters", "Show all projects")}
				</Button>
			) : null}
		</div>
	);
}

function Pagination({
	data,
	onPage,
}: {
	data: GovProjectList;
	onPage: (page: number) => void;
}) {
	const { t } = useTranslation("admin");
	const from = (data.page - 1) * data.pageSize + 1;
	const to = Math.min(data.page * data.pageSize, data.total);
	const hasPrevious = data.page > 1;
	const hasNext = to < data.total;
	return (
		<div className="flex flex-wrap items-center justify-between gap-3 border-t px-3.5 py-3 text-[13px] text-muted-foreground">
			<span aria-live="polite">
				{t("govPageRange", "{{from}}–{{to}} of {{total}}", {
					from: formatCount(from),
					to: formatCount(to),
					total: formatCount(data.total),
				})}
			</span>
			{hasPrevious || hasNext ? (
				<div className="flex items-center gap-1">
					<Button
						variant="outline"
						size="icon"
						className="size-8"
						disabled={!hasPrevious}
						onClick={() => onPage(data.page - 1)}
						aria-label={t("govPreviousPage", "Previous page")}
					>
						<ChevronLeft aria-hidden="true" />
					</Button>
					<Button
						variant="outline"
						size="icon"
						className="size-8"
						disabled={!hasNext}
						onClick={() => onPage(data.page + 1)}
						aria-label={t("govNextPage", "Next page")}
					>
						<ChevronRight aria-hidden="true" />
					</Button>
				</div>
			) : null}
		</div>
	);
}
