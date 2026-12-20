"use client";

import { useTranslation } from "@flow-like/locales";
import { AppWindow, ChevronRight, ClipboardCheck } from "lucide-react";
import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { type ReactNode, useCallback, useMemo } from "react";
import { isMissingResourceError } from "../../../../lib/api-error";
import { Avatar, AvatarFallback, AvatarImage } from "../../../ui/avatar";
import { Button } from "../../../ui/button";
import { Skeleton } from "../../../ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "../../../ui/tabs";
import { QueryErrorState } from "../admin-usage-shared";
import { useGovProject } from "./api";
import { ProjectStatusChip, RiskChip } from "./chips";
import { GOV_PROJECT_TABS, type GovProjectTab, govHref } from "./links";
import { ProjectComplianceTab } from "./project-compliance";
import { ProjectCostTab } from "./project-cost";
import { ProjectFindingsTab } from "./project-findings";
import { ProjectOverviewTab } from "./project-overview";
import { ProjectPeopleTab } from "./project-people";
import { initialsOf } from "./project-shared";
import { ProjectUsesTab } from "./project-uses";
import { useVisibilityCopy } from "./reviews-copy";
import { GovCard, GovernanceShell } from "./shell";
import type { GovProjectDetail } from "./types";

function isProjectTab(value: string | null): value is GovProjectTab {
	return (
		value !== null && (GOV_PROJECT_TABS as readonly string[]).includes(value)
	);
}

function useProjectTab() {
	const router = useRouter();
	const pathname = usePathname();
	const searchParams = useSearchParams();
	const raw = searchParams.get("tab");
	const tab: GovProjectTab = isProjectTab(raw) ? raw : "overview";
	const setTab = useCallback(
		(next: GovProjectTab) => {
			const params = new URLSearchParams(searchParams.toString());
			if (next === "overview") params.delete("tab");
			else params.set("tab", next);
			const query = params.toString();
			router.replace(query ? `${pathname}?${query}` : pathname, {
				scroll: false,
			});
		},
		[router, pathname, searchParams],
	);
	return [tab, setTab] as const;
}

function useTabLabels() {
	const { t } = useTranslation("admin");
	return useMemo<Record<GovProjectTab, string>>(
		() => ({
			overview: t("govProjectTabOverview", "Overview"),
			uses: t("govProjectTabUses", "What it uses"),
			checks: t("govProjectTabChecks", "Board checks"),
			people: t("govProjectTabPeople", "People"),
			cost: t("govProjectTabCost", "Cost"),
			compliance: t("govProjectTabCompliance", "Compliance"),
		}),
		[t],
	);
}

function Breadcrumb({ name }: { name: string | null }) {
	const { t } = useTranslation("admin");
	return (
		<nav aria-label={t("govBreadcrumb", "Breadcrumb")}>
			<ol className="flex flex-wrap items-center gap-1.5 text-sm text-muted-foreground">
				<li>
					<Link href={govHref.overview()} className="hover:text-foreground">
						{t("govNavLabel", "Governance")}
					</Link>
				</li>
				<li aria-hidden="true">
					<ChevronRight className="size-3.5" />
				</li>
				<li>
					<Link href={govHref.projects()} className="hover:text-foreground">
						{t("govTabProjects", "Projects")}
					</Link>
				</li>
				{name ? (
					<>
						<li aria-hidden="true">
							<ChevronRight className="size-3.5" />
						</li>
						<li aria-current="page" className="font-medium text-foreground">
							{name}
						</li>
					</>
				) : null}
			</ol>
		</nav>
	);
}

function ProjectIcon({ name, icon }: { name: string; icon: string | null }) {
	return (
		<Avatar aria-hidden="true" className="size-12 rounded-xl">
			{icon ? <AvatarImage src={icon} alt="" className="object-cover" /> : null}
			<AvatarFallback className="rounded-xl bg-primary/15 text-base font-semibold text-primary">
				{initialsOf(name)}
			</AvatarFallback>
		</Avatar>
	);
}

function ProjectHeader({ detail }: { detail: GovProjectDetail }) {
	const { t } = useTranslation("admin");
	const visibility = useVisibilityCopy();
	const row = detail.project;
	const firstReview = detail.openReviews[0];
	const facts = [
		row.ownerName
			? t("govProjectOwner", "Owner {{name}}", { name: row.ownerName })
			: null,
		detail.version ? `v${detail.version}` : null,
		row.visibility ? visibility.label(row.visibility) : null,
	].filter((fact): fact is string => !!fact);

	return (
		<div className="flex flex-wrap items-center gap-4">
			<ProjectIcon name={row.name} icon={row.icon} />
			<div className="min-w-0 flex-1 basis-[420px]">
				<h1 className="truncate text-2xl font-semibold tracking-tight">
					{row.name}
				</h1>
				<div className="mt-1.5 flex flex-wrap items-center gap-2">
					<RiskChip risk={row.risk} />
					<ProjectStatusChip row={row} />
					{facts.length > 0 ? (
						<span className="text-xs text-muted-foreground">
							{facts.join(" · ")}
						</span>
					) : null}
				</div>
			</div>
			<div className="flex flex-wrap items-center gap-2">
				<Button asChild variant="outline">
					<Link href={`/library/config?id=${encodeURIComponent(row.appId)}`}>
						<AppWindow />
						{t("govOpenApp", "Open app")}
					</Link>
				</Button>
				{firstReview ? (
					<Button asChild>
						<Link href={govHref.reviews(firstReview.id)}>
							<ClipboardCheck />
							{t("govStartReview", "Start review")}
						</Link>
					</Button>
				) : null}
			</div>
		</div>
	);
}

const TAB_LIST_CLASS =
	"h-auto w-full justify-start gap-0.5 overflow-x-auto rounded-none border-b bg-transparent p-0";

const TAB_TRIGGER_CLASS =
	"-mb-px h-11 flex-none rounded-none border-0 border-b-2 border-transparent px-3.5 text-sm font-medium text-muted-foreground shadow-none hover:text-foreground data-[state=active]:border-primary data-[state=active]:bg-transparent data-[state=active]:text-foreground data-[state=active]:shadow-none dark:data-[state=active]:border-primary dark:data-[state=active]:bg-transparent";

function ProjectBody({
	appId,
	detail,
}: { appId: string; detail: GovProjectDetail }) {
	const { t } = useTranslation("admin");
	const labels = useTabLabels();
	const [tab, setTab] = useProjectTab();
	const onValueChange = useCallback(
		(value: string) => {
			if (isProjectTab(value)) setTab(value);
		},
		[setTab],
	);

	return (
		<>
			<Breadcrumb name={detail.project.name} />
			<ProjectHeader detail={detail} />
			<Tabs value={tab} onValueChange={onValueChange} className="gap-6">
				<TabsList
					aria-label={t("govProjectTabsLabel", "Project")}
					className={TAB_LIST_CLASS}
				>
					{GOV_PROJECT_TABS.map((id) => (
						<TabsTrigger key={id} value={id} className={TAB_TRIGGER_CLASS}>
							{labels[id]}
						</TabsTrigger>
					))}
				</TabsList>
				<TabsContent value="overview">
					<ProjectOverviewTab detail={detail} onTab={setTab} />
				</TabsContent>
				<TabsContent value="uses">
					<ProjectUsesTab appId={appId} uses={detail.uses} />
				</TabsContent>
				<TabsContent value="checks">
					<ProjectFindingsTab appId={appId} />
				</TabsContent>
				<TabsContent value="people">
					<ProjectPeopleTab people={detail.people} />
				</TabsContent>
				<TabsContent value="cost">
					<ProjectCostTab cost={detail.cost} />
				</TabsContent>
				<TabsContent value="compliance">
					<ProjectComplianceTab appId={appId} compliance={detail.compliance} />
				</TabsContent>
			</Tabs>
		</>
	);
}

const FACT_SKELETONS = ["a", "b", "c", "d", "e", "f"] as const;

function ProjectSkeleton() {
	const { t } = useTranslation("admin");
	return (
		<div
			aria-busy="true"
			aria-label={t("govProjectLoading", "Loading project")}
			className="flex flex-col gap-6"
		>
			<Skeleton className="h-4 w-56" />
			<div className="flex items-center gap-4">
				<Skeleton className="size-12 rounded-xl" />
				<div className="flex flex-1 flex-col gap-2">
					<Skeleton className="h-7 w-72" />
					<Skeleton className="h-5 w-96 max-w-full" />
				</div>
				<Skeleton className="h-9 w-28" />
			</div>
			<Skeleton className="h-11 w-full max-w-xl" />
			<div className="flex flex-wrap gap-6">
				<div className="flex min-w-0 flex-[999_1_600px] flex-col gap-6">
					<Skeleton className="h-48 w-full rounded-xl" />
					<div className="grid grid-cols-[repeat(auto-fit,minmax(180px,1fr))] gap-3">
						{FACT_SKELETONS.map((key) => (
							<Skeleton key={key} className="h-24 rounded-xl" />
						))}
					</div>
				</div>
				<div className="flex min-w-0 flex-[1_1_300px] flex-col gap-4">
					<Skeleton className="h-36 w-full rounded-xl" />
					<Skeleton className="h-28 w-full rounded-xl" />
				</div>
			</div>
		</div>
	);
}

function ProjectMissing() {
	const { t } = useTranslation("admin");
	return (
		<>
			<Breadcrumb name={null} />
			<GovCard className="flex flex-col items-start gap-3 px-6 py-8">
				<h1 className="text-lg font-semibold">
					{t("govProjectGone", "This project no longer exists")}
				</h1>
				<p className="text-sm text-muted-foreground">
					{t(
						"govProjectGoneHint",
						"It may have been deleted, or the link points to a project you can’t see.",
					)}
				</p>
				<Button asChild variant="outline">
					<Link href={govHref.projects()}>
						{t("govBackToProjects", "Back to Projects")}
					</Link>
				</Button>
			</GovCard>
		</>
	);
}

export function GovernanceProjectPage({ appId }: { appId: string }) {
	const { t } = useTranslation("admin");
	const project = useGovProject(appId);

	let body: ReactNode;
	if (project.data) body = <ProjectBody appId={appId} detail={project.data} />;
	else if (project.isError && isMissingResourceError(project.error))
		body = <ProjectMissing />;
	else if (project.isError)
		body = (
			<>
				<Breadcrumb name={null} />
				<QueryErrorState
					message={t(
						"govProjectLoadError",
						"This project could not be loaded. Try again to see its issues, models, people and cost.",
					)}
					onRetry={() => void project.refetch()}
					retrying={project.isFetching}
				/>
			</>
		);
	else body = <ProjectSkeleton />;

	return <GovernanceShell section="projects">{body}</GovernanceShell>;
}
