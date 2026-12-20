"use client";

import { useTranslation } from "@flow-like/locales";
import { FilesIcon, LayoutGridIcon, Sparkles } from "lucide-react";
import { useRouter } from "next/navigation";
import {
	type ReactNode,
	useCallback,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { useIsMobile } from "../../hooks/use-mobile";
import { useRecentAppScope, useRecentApps } from "../../hooks/use-recent-apps";
import { useReportAppActivity } from "../../hooks/use-report-app-activity";
import { useSearch } from "../../hooks/use-search-index";
import { useAppCategoryLabel } from "../../lib/app-category";
import { emitGuideEvent } from "../../lib/guide/guide-events";
import { recordRecentApp } from "../../lib/recent-apps";
import { cn } from "../../lib/utils";
import { useRequestBotDen } from "../../state/bot-den";
import { CreateFlowDialog } from "../create-flow-dialog";
import { EmptyState } from "../ui/empty-state";
import { useMobileHeader } from "../ui/mobile-header";
import { LibraryAppCard } from "./library-card";
import { GridCell, MobileSuiteSheet, type RenderMember } from "./library-grid";
import {
	ALL_FILTER,
	FAVORITES_FILTER,
	GRID_GAP,
	GRID_MIN,
	type LibraryCell,
	type LibrarySection,
	buildCells,
	gridColumns,
	insertDrawer,
} from "./library-layout";
import { LibraryPhoneActions } from "./library-phone-actions";
import { QuickSettings, type QuickTarget } from "./library-quick-settings";
import { JoinInlineExpanded, LibrarySkeleton } from "./library-sub-components";
import { suiteName } from "./library-suite";
import { FilterBar, type FilterChip, LibraryToolbar } from "./library-toolbar";
import type { LibraryItem, SortMode } from "./library-types";
import {
	RECENT_SHELVES_MIN_APPS,
	compareItems,
	recentlyUsedItems,
} from "./library-types";
import {
	type LibraryModel,
	useCreateProject,
	useLibraryModel,
} from "./use-library-model";

export interface LibraryPageProps {
	onAppClick?: (appId: string) => void;
	extraToolbarActions?: React.ReactNode;
	/** Imports an app from a file; a phone offers it in the header's Add apps sheet. */
	onImport?: () => void;
	isAuthenticated?: boolean;
	renderExtras?: (helpers: {
		refetchApps: () => Promise<void>;
	}) => React.ReactNode;
}

const SORT_KEY = "library.sortMode";
const GROUPED_KEY = "library.grouped";
const PICK_UP_LIMIT = 4;
const PICK_UP_LIMIT_MOBILE = 3;

const parseSort = (raw: string | null): SortMode =>
	raw === "alpha" ? "alpha" : "recent";
const sortToString = (value: SortMode) => value;
const parseGrouped = (raw: string | null) => raw !== "false";
const groupedToString = (value: boolean) => String(value);

function useStoredState<T>(
	key: string,
	parse: (raw: string | null) => T,
	serialize: (value: T) => string,
) {
	const [value, setValue] = useState<T>(() =>
		parse(
			typeof window === "undefined" ? null : window.localStorage.getItem(key),
		),
	);
	useEffect(() => {
		window.localStorage.setItem(key, serialize(value));
	}, [key, serialize, value]);
	return [value, setValue] as const;
}

/** Width of an element, kept current with a ResizeObserver. */
function useElementWidth() {
	const [width, setWidth] = useState(0);
	const observer = useRef<ResizeObserver | null>(null);
	const ref = useCallback((node: HTMLElement | null) => {
		observer.current?.disconnect();
		observer.current = null;
		if (!node) return;
		setWidth(node.getBoundingClientRect().width);
		observer.current = new ResizeObserver(([entry]) =>
			setWidth(entry.contentRect.width),
		);
		observer.current.observe(node);
	}, []);
	useEffect(() => () => observer.current?.disconnect(), []);
	return [ref, width] as const;
}

const SEARCH_OPTIONS = {
	fields: [
		"name",
		"description",
		"long_description",
		"tags",
		"use_case",
		"app.primary_category",
		"id",
	],
	boost: { name: 4, tags: 2, use_case: 1.5, description: 1 },
};

/** The grid's cells: search results, or the filtered sections, plus the open suite's drawer. */
function useLibraryCells({
	model,
	query,
	filter,
	grouped,
	sortMode,
	openSuiteId,
	columns,
}: Readonly<{
	model: LibraryModel;
	query: string;
	filter: string;
	grouped: boolean;
	sortMode: SortMode;
	openSuiteId: string | null;
	columns: number | null;
}>): LibraryCell[] {
	const searchResults = useSearch(model.itemsForDisplay, query, SEARCH_OPTIONS);
	const needle = query.trim().toLocaleLowerCase();

	return useMemo(() => {
		const base: LibraryCell[] = needle
			? [
					...model.suiteGroups
						.filter((suite) =>
							suiteName(suite, "").toLocaleLowerCase().includes(needle),
						)
						.map(
							(suite): LibraryCell => ({
								kind: "suite",
								key: `suite:${suite.group.id}`,
								suite,
							}),
						),
					...searchResults.map(
						(item): LibraryCell => ({
							kind: "app",
							key: `app:${item.id}`,
							item,
						}),
					),
				]
			: buildCells({
					sections: model.sections,
					filter,
					grouped,
					favorites: model.favoriteItems,
					compare: (a, b) => compareItems(a, b, sortMode),
				});
		return columns === null ? base : insertDrawer(base, openSuiteId, columns);
	}, [
		needle,
		searchResults,
		model.suiteGroups,
		model.sections,
		model.favoriteItems,
		filter,
		grouped,
		sortMode,
		openSuiteId,
		columns,
	]);
}

/** A filter that no longer matches anything (its last app moved away) falls back to All. */
function resolveFilter(filter: string, model: LibraryModel): string {
	if (filter === FAVORITES_FILTER) {
		return model.favoriteItems.length > 0 ? filter : ALL_FILTER;
	}
	return model.sections.some((section) => section.id === filter)
		? filter
		: ALL_FILTER;
}

export function LibraryPage({
	onAppClick,
	extraToolbarActions,
	onImport,
	isAuthenticated = true,
	renderExtras,
}: Readonly<LibraryPageProps>) {
	const { t } = useTranslation("common");
	const categoryLabel = useAppCategoryLabel();
	const router = useRouter();
	const isMobile = useIsMobile();
	const mainRef = useRef<HTMLElement>(null);
	useRequestBotDen(true, mainRef);

	const recentScope = useRecentAppScope();
	const recentScopeKey = JSON.stringify(recentScope);
	const recentUses = useRecentApps(recentScope);

	const [query, setQuery] = useState("");
	const [visibilityMode, setVisibilityMode] = useState(false);
	const [createFlowOpen, setCreateFlowOpen] = useState(false);
	const [filter, setFilter] = useState<string>(ALL_FILTER);
	const [openSuiteId, setOpenSuiteId] = useState<string | null>(null);
	const [quickTarget, setQuickTarget] = useState<QuickTarget | null>(null);
	const [sortMode, setSortMode] = useStoredState(
		SORT_KEY,
		parseSort,
		sortToString,
	);
	const [grouped, setGrouped] = useStoredState(
		GROUPED_KEY,
		parseGrouped,
		groupedToString,
	);
	const [gridRef, gridWidth] = useElementWidth();

	const model = useLibraryModel({ visibilityMode, sortMode });
	const createProject = useCreateProject(model);
	const isSearching = query.trim().length > 0;
	const activeFilter = resolveFilter(filter, model);
	const cells = useLibraryCells({
		model,
		query,
		filter: activeFilter,
		grouped,
		sortMode,
		openSuiteId,
		columns: isMobile ? null : gridColumns(gridWidth),
	});

	// Opens are recorded here as well as on the app page: an app without an
	// active event never reaches the page's recorder.
	const reportActivity = useReportAppActivity();
	const openApp = useCallback(
		(appId: string) => {
			recordRecentApp(JSON.parse(recentScopeKey), appId);
			reportActivity(appId);
			if (onAppClick) {
				onAppClick(appId);
				return;
			}
			router.push(`/use?id=${appId}`);
		},
		[onAppClick, recentScopeKey, reportActivity, router],
	);

	const openedAt = useMemo(
		() => new Map(recentUses.map((use) => [use.appId, use.lastOpenedAt])),
		[recentUses],
	);

	const showPickUp =
		!visibilityMode &&
		!isSearching &&
		activeFilter === ALL_FILTER &&
		model.allItems.length >= RECENT_SHELVES_MIN_APPS;
	const pickUpItems = useMemo(
		() =>
			showPickUp
				? recentlyUsedItems(
						model.allItems,
						recentUses,
						new Set(model.pinnedItems.map((item) => item.id)),
						isMobile ? PICK_UP_LIMIT_MOBILE : PICK_UP_LIMIT,
					)
				: [],
		[showPickUp, model.allItems, model.pinnedItems, recentUses, isMobile],
	);

	const pickFilter = useCallback((id: string) => {
		setFilter(id);
		setOpenSuiteId(null);
	}, []);

	useEffect(() => {
		if (!openSuiteId || isMobile) return;
		const onKey = (event: KeyboardEvent) => {
			if (event.key === "Escape" && !quickTarget) setOpenSuiteId(null);
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, [openSuiteId, isMobile, quickTarget]);

	const { profileAppMap, activeAppIds, toggleInLibrary } = model;
	const renderApp = useCallback(
		(
			item: LibraryItem,
			options: {
				variant?: "grid" | "row";
				subtitle?: string;
				accent?: string;
			} = {},
		) => (
			<LibraryAppCard
				item={item}
				variant={options.variant}
				compact={isMobile && options.variant !== "row"}
				subtitle={options.subtitle}
				accent={options.accent}
				href={`/use?id=${item.id}`}
				openedAt={openedAt.get(item.id)}
				favorite={!visibilityMode && !!profileAppMap.get(item.id)?.favorite}
				pinned={!visibilityMode && !!profileAppMap.get(item.id)?.pinned}
				toggleMode={visibilityMode}
				hidden={!activeAppIds.has(item.id)}
				onActivate={() =>
					visibilityMode ? void toggleInLibrary(item.id) : openApp(item.id)
				}
				onQuick={() => setQuickTarget({ kind: "app", item })}
			/>
		),
		[
			isMobile,
			openedAt,
			visibilityMode,
			profileAppMap,
			activeAppIds,
			toggleInLibrary,
			openApp,
		],
	);

	const renderMember = useCallback<RenderMember>(
		(suite, variant) => (item, primary) =>
			renderApp(item, {
				variant,
				subtitle: primary
					? t("libraryMainApp", "Main app")
					: suiteName(suite, t("untitledSuite", "Untitled suite")),
				accent: "var(--primary)",
			}),
		[renderApp, t],
	);

	const sectionLabel = useCallback(
		(section: LibrarySection) => {
			if (section.kind === "pinned") return t("pinned", "Pinned");
			if (section.kind === "suites") return t("suites", "Suites");
			return categoryLabel(section.category);
		},
		[t, categoryLabel],
	);

	const openCreate = useCallback(() => {
		setCreateFlowOpen(true);
		emitGuideEvent("library:create-opened");
	}, []);

	useMobileHeader(
		{
			title: t("myApps", "My Apps"),
			right: (
				<LibraryPhoneActions
					visibilityMode={visibilityMode}
					onVisibilityModeChange={setVisibilityMode}
					onCreate={openCreate}
					onImport={onImport}
				/>
			),
		},
		[t, visibilityMode, openCreate, onImport],
	);

	const createFlowDialog = (
		<CreateFlowDialog
			open={createFlowOpen}
			onOpenChange={setCreateFlowOpen}
			onCreateProject={createProject}
			isAuthenticated={isAuthenticated}
			defaultOnline={isAuthenticated}
			toast={toast}
		/>
	);
	const extras = renderExtras?.({ refetchApps: model.refetchApps });

	if (model.isLoading) {
		return (
			<main className="flex w-full min-h-0 flex-1 flex-col">
				<LibrarySkeleton compact={isMobile} />
			</main>
		);
	}

	if (model.allItems.length === 0 && model.allAvailableItems.length === 0) {
		return (
			<LibraryEmpty onCreate={openCreate}>
				{extras}
				{createFlowDialog}
			</LibraryEmpty>
		);
	}

	const chips: FilterChip[] = [
		{
			id: ALL_FILTER,
			label: t("all", "All"),
			count: model.itemsForDisplay.length,
		},
		...(model.favoriteItems.length > 0
			? [
					{
						id: FAVORITES_FILTER,
						label: t("favorites", "Favorites"),
						count: model.favoriteItems.length,
					},
				]
			: []),
		...model.sections.map((section) => ({
			id: section.id,
			label: sectionLabel(section),
			count: section.apps.length + section.suites.length,
		})),
	];

	return (
		<main ref={mainRef} className="flex w-full min-h-0 flex-1 flex-col">
			<LibraryToolbar
				query={query}
				onQueryChange={setQuery}
				visibilityMode={visibilityMode}
				onVisibilityModeChange={setVisibilityMode}
				onCreate={openCreate}
				extraActions={extraToolbarActions}
				compact={isMobile}
			/>

			{extras}

			<div
				className={cn(
					"min-h-0 flex-1 overflow-auto pb-12",
					isMobile ? "px-4" : "px-8",
				)}
			>
				{pickUpItems.length > 0 && (
					<section className="mt-3">
						<h2 className="mb-3 text-xs font-semibold uppercase tracking-[0.08em] text-muted-foreground">
							{t("libraryPickUp", "Pick up where you left off")}
						</h2>
						<div className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,300px),1fr))] gap-3">
							{pickUpItems.map((item) => (
								<div key={item.id} className="min-w-0">
									{renderApp(item, { variant: "row" })}
								</div>
							))}
						</div>
					</section>
				)}

				{isSearching ? (
					<p className="mt-6 text-xs font-semibold uppercase tracking-[0.08em] text-muted-foreground">
						{t("libraryResultCount", "{{count}} results", {
							count: cells.length,
						})}
					</p>
				) : (
					<FilterBar
						chips={chips}
						active={activeFilter}
						onPick={pickFilter}
						grouped={grouped}
						onGroupedChange={setGrouped}
						sortMode={sortMode}
						onSortToggle={() =>
							setSortMode((mode) => (mode === "recent" ? "alpha" : "recent"))
						}
						showGroupToggle={activeFilter === ALL_FILTER}
						compact={isMobile}
						spaced={pickUpItems.length > 0}
					/>
				)}

				<div
					ref={gridRef}
					className={cn("mt-[18px] grid", isMobile && "grid-cols-2 gap-3")}
					style={
						isMobile
							? undefined
							: {
									gridTemplateColumns: `repeat(auto-fill, minmax(min(100%, ${GRID_MIN}px), 1fr))`,
									gap: GRID_GAP,
								}
					}
				>
					{cells.map((cell) => (
						<GridCell
							key={cell.key}
							cell={cell}
							compact={isMobile}
							gridWidth={gridWidth}
							openSuiteId={openSuiteId}
							sectionLabel={sectionLabel}
							onFilter={pickFilter}
							onToggleSuite={(id) =>
								setOpenSuiteId((current) => (current === id ? null : id))
							}
							onCloseSuite={() => setOpenSuiteId(null)}
							onQuick={setQuickTarget}
							renderApp={renderApp}
							renderMember={renderMember}
						/>
					))}
				</div>

				{cells.length === 0 && (
					<p className="mt-16 text-center text-sm text-muted-foreground">
						{isSearching
							? t("libraryNoMatches", "No apps match “{{query}}”", {
									query: query.trim(),
								})
							: t("libraryNothingHere", "Nothing here yet.")}
					</p>
				)}
			</div>

			{isMobile && (
				<MobileSuiteSheet
					suite={
						model.suiteGroups.find((suite) => suite.group.id === openSuiteId) ??
						null
					}
					onClose={() => setOpenSuiteId(null)}
					renderMember={renderMember}
				/>
			)}

			<QuickSettings
				target={quickTarget}
				mobile={isMobile}
				prefsOf={model.prefsOf}
				onPrefsChange={model.setPrefs}
				onOpenChange={(open) => {
					if (!open) setQuickTarget(null);
				}}
				onSaved={model.refetchAll}
			/>
			{createFlowDialog}
		</main>
	);
}

function LibraryEmpty({
	onCreate,
	children,
}: Readonly<{ onCreate: () => void; children: ReactNode }>) {
	const { t } = useTranslation("common");
	return (
		<main className="flex w-full min-h-0 flex-1 flex-col items-center justify-center px-4">
			<div className="w-full max-w-md space-y-10">
				<div className="space-y-3 text-center">
					<h1 className="text-2xl font-semibold tracking-tight">
						{t("yourLibrary", "Your Library")}
					</h1>
					<p className="text-sm text-muted-foreground/70">
						{t(
							"appsYouCreateOrJoinWillAppearHere",
							"Apps you create or join will appear here",
						)}
					</p>
				</div>

				<EmptyState
					action={[
						{
							label: "Create Your First App",
							onClick: onCreate,
							guide: "library-new-app",
						},
					]}
					icons={[Sparkles, LayoutGridIcon, FilesIcon]}
					className="w-full rounded-2xl border border-dashed border-border/30 bg-muted/5"
					title={t("noAppsYet", "No apps yet")}
					description={t(
						"createYourFirstAppOrJoinOneWithAnInviteLink",
						"Create your first app or join one with an invite link.",
					)}
				/>

				<div className="relative">
					<div className="absolute inset-0 flex items-center">
						<span className="w-full border-t border-border/20" />
					</div>
					<div className="relative flex justify-center text-xs">
						<span className="bg-background px-3 text-muted-foreground/50">
							{t("orJoinAProject", "or join a project")}
						</span>
					</div>
				</div>

				<JoinInlineExpanded />
			</div>
			{children}
		</main>
	);
}
