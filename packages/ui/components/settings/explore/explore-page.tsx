"use client";

import {
	AlertDialog,
	AlertDialogAction,
	AlertDialogCancel,
	AlertDialogContent,
	AlertDialogDescription,
	AlertDialogFooter,
	AlertDialogHeader,
	AlertDialogTitle,
	Badge,
	Button,
	Card,
	Input,
	Label,
	PermissionNotice,
	RolePermissions,
	SectionLockedPanel,
	useAppPermissions,
	useAssistantSurface,
	useBackend,
	useInvalidateInvoke,
	useInvoke,
} from "@flow-like/flow-like-ui";
import {
	ObjectExplorerPanel,
	OntologyActionsPanel,
	OntologyModelPanel,
	OntologySharingPanel,
} from "@flow-like/flow-like-ui/components/settings/data-studio/data-studio-panels";
import { ExternalDatabasesSection } from "@flow-like/flow-like-ui/components/settings/data-studio/external-databases";
import { ForecastWorkspace } from "@flow-like/flow-like-ui/components/settings/data-studio/forecasting/forecast-workspace";
import {
	type DataStudioTableInfo,
	OntologySetupDialog,
} from "@flow-like/flow-like-ui/components/settings/data-studio/ontology-setup-dialog";
import { QueryWorkbench } from "@flow-like/flow-like-ui/components/settings/data-studio/query-workbench";
import { TableDesignerDialog } from "@flow-like/flow-like-ui/components/settings/data-studio/table-designer-dialog";
import { OntologyExplorer } from "@flow-like/flow-like-ui/components/ui/graph";
import { useInvalidateOntologyTable } from "@flow-like/flow-like-ui/components/ui/graph/use-object-edit-fields";
import { selectProfileForecastingModels } from "@flow-like/flow-like-ui/lib/bit/forecasting-model";
import { getErrorMessage } from "@flow-like/flow-like-ui/lib/error-message";
import { asArray } from "@flow-like/flow-like-ui/lib/response-shape";
import type {
	IDatabaseSelector,
	ITableSummary,
} from "@flow-like/flow-like-ui/state/backend-state/db-state";
import type {
	CreateOverlayPayload,
	EdgeLabelMapping,
	GraphOverlay,
	NodeLabelMapping,
	UpdateOntologyObjectPayload,
} from "@flow-like/flow-like-ui/state/backend-state/graph-state";
import { useRequestBotDen } from "@flow-like/flow-like-ui/state/bot-den";
import { i18n as i18next, useTranslation } from "@flow-like/locales";
import {
	AlertTriangle,
	ArrowDownAZ,
	ArrowLeftIcon,
	ArrowUpAZ,
	Cloud,
	Database,
	Loader2,
	Plus,
	RefreshCw,
	Search,
	Trash2,
	X,
} from "lucide-react";
import {
	type ReadonlyURLSearchParams,
	usePathname,
	useRouter,
	useSearchParams,
} from "next/navigation";
import type React from "react";
import {
	type RefObject,
	useCallback,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import {
	databaseSelectorFromParams,
	setDatabaseSelectorParams,
} from "../data-studio/database-reference";
import {
	DataStudioHome,
	DataStudioPageBar,
	type DataStudioSection,
	type DataStudioSelection,
} from "./data-studio-home";
import {
	type SourceEntry,
	type SourceFacet,
	SourceFacetBar,
	SourceGrid,
	countAttention,
	matchesFacet,
} from "./source-cards";
import { DEFAULT_TABLE_PAGE_SIZE, TableInspector } from "./table-inspector";

export interface ExploreDataPageProps {
	appId: string;
	/** The name of Data Studio's first page in its back buttons; hosts that call it something else pass theirs. */
	homeLabel?: string;
	/** Host entries at the end of the home list's ⋯ menu, such as "Open full view". */
	menuItems?: React.ReactNode;
}

const READ_DATA = [RolePermissions.ReadFiles, RolePermissions.ReadDatabase];
const WRITE_DATA = [RolePermissions.WriteFiles, RolePermissions.WriteDatabase];

// Mirrors the server-side cascade matcher: bare name, case sensitive, one
// optional trailing `.lance` tolerated on either side.
function normalizeTableName(name: string): string {
	const trimmed = name.trim();
	return trimmed.endsWith(".lance") ? trimmed.slice(0, -6) : trimmed;
}

function formatList(values: string[]): string {
	return values.join(", ");
}

/** From this width the home list stays on the left and the open page fills the rest. */
const WIDE_STUDIO_PX = 896;

function useWideStudio(ref: RefObject<HTMLElement | null>): boolean {
	const [wide, setWide] = useState(false);
	useEffect(() => {
		const element = ref.current;
		if (!element) return;
		const measure = () => setWide(element.clientWidth >= WIDE_STUDIO_PX);
		measure();
		const observer = new ResizeObserver(measure);
		observer.observe(element);
		return () => observer.disconnect();
	}, [ref]);
	return wide;
}

const StudioRoot: React.FC<{
	children: React.ReactNode;
	rootRef?: RefObject<HTMLDivElement | null>;
}> = ({ children, rootRef }) => (
	<div ref={rootRef} className="@container/ds h-full min-h-0 min-w-0">
		{children}
	</div>
);

export const ExploreDataPage: React.FC<ExploreDataPageProps> = ({
	appId,
	homeLabel,
	menuItems,
}) => {
	const router = useRouter();
	const searchParams = useSearchParams();
	const tableParam = searchParams?.get("table") ?? null;
	const overlayParam = searchParams?.get("overlay") ?? null;
	const studioView = searchParams?.get("view") ?? "overview";
	const forecastId =
		studioView === "forecast" ? searchParams?.get("forecast") : undefined;
	const pathname = usePathname();

	const table = useMemo(() => {
		if (!tableParam) return "";
		try {
			return decodeURIComponent(tableParam);
		} catch {
			return tableParam;
		}
	}, [tableParam]);

	const userScoped = searchParams?.get("scope") === "user";

	// Publish the open Data Studio page so the global assistant resolves "this data" to this
	// app/overlay instead of asking which app. Cleared on unmount.
	const setDataStudioSurface = useAssistantSurface(
		(state) => state.setDataStudioSurface,
	);
	// `data_studio_section` already renders app/overlay NAMES and has been showing raw ids
	// because nothing populated them. Both queries are keyed exactly as DatabaseOverview's,
	// so react-query serves them from the same cache entry rather than refetching.
	const surfaceBackend = useBackend();
	const surfaceAppMeta = useInvoke(
		surfaceBackend.appState.getAppMeta,
		surfaceBackend.appState,
		[appId],
	);
	const surfaceOverlays = useInvoke(
		surfaceBackend.graphState.listOverlays,
		surfaceBackend.graphState,
		[appId],
	);
	const overlayNames = useMemo(
		() => asArray(surfaceOverlays.data).map((overlay) => overlay.name),
		[surfaceOverlays.data],
	);
	const overlayName = useMemo(
		() =>
			overlayParam
				? asArray(surfaceOverlays.data).find(
						(overlay) => overlay.id === overlayParam,
					)?.name
				: undefined,
		[surfaceOverlays.data, overlayParam],
	);
	const appName = surfaceAppMeta.data?.name;
	useEffect(() => {
		setDataStudioSurface({
			appId,
			appName,
			overlayId: overlayParam ?? undefined,
			overlayName,
			overlayNames,
			selectedTable: table || undefined,
			view: studioView,
			forecastId: forecastId || undefined,
			userScoped,
		});
		return () => setDataStudioSurface(null);
	}, [
		appId,
		appName,
		overlayParam,
		overlayName,
		overlayNames,
		table,
		studioView,
		forecastId,
		userScoped,
		setDataStudioSurface,
	]);

	// The ontology and table views are what FlowPilot actually works on here, so they get the
	// launcher; DatabaseOverview decides for itself per tab.
	const studioRootRef = useRef<HTMLDivElement>(null);
	useRequestBotDen(!!overlayParam || !!table, studioRootRef);
	const wide = useWideStudio(studioRootRef);

	const detail = useMemo<StudioDetail>(() => {
		if (overlayParam) return { kind: "ontology", id: overlayParam, userScoped };
		if (table) return { kind: "table", name: table, userScoped };
		return null;
	}, [overlayParam, table, userScoped]);

	const closeDetail = useCallback(() => {
		const params = new URLSearchParams(searchParams?.toString() ?? "");
		for (const name of [
			"overlay",
			"table",
			"scope",
			"branch",
			"version",
			"tag",
			"page",
			"pageSize",
		])
			params.delete(name);
		router.push(`${pathname}?${params.toString()}`);
	}, [router, pathname, searchParams]);

	return (
		<StudioRoot rootRef={studioRootRef}>
			<DatabaseOverview
				appId={appId}
				searchParams={searchParams}
				detail={detail}
				onCloseDetail={closeDetail}
				wide={wide}
				homeLabel={homeLabel}
				menuItems={menuItems}
			/>
		</StudioRoot>
	);
};

export const DataStudioPage = ExploreDataPage;

function TableView({
	table,
	appId,
	userScoped,
	onBack,
	showBack = true,
}: Readonly<{
	table: string;
	appId: string;
	userScoped?: boolean;
	/** Where the page goes when it closes, also after the table is deleted. */
	onBack: () => void;
	/** Off while the home list is visible beside the table. */
	showBack?: boolean;
}>) {
	const router = useRouter();
	const pathname = usePathname();
	const searchParams = useSearchParams();
	const selection = useMemo(() => {
		try {
			return {
				selector: databaseSelectorFromParams(searchParams),
				error: undefined,
			};
		} catch (error) {
			return { selector: {}, error: getErrorMessage(error) };
		}
	}, [searchParams]);
	const selectReference = useCallback(
		(next: IDatabaseSelector) => {
			const params = new URLSearchParams(searchParams.toString());
			setDatabaseSelectorParams(params, next);
			router.replace(`${pathname}?${params.toString()}`, { scroll: false });
		},
		[router, pathname, searchParams],
	);

	const pageParam = searchParams?.get("page");
	const pageSizeParam = searchParams?.get("pageSize");
	const page = pageParam ? Math.max(1, Number.parseInt(pageParam, 10) || 1) : 1;
	const pageSize = pageSizeParam
		? Number.parseInt(pageSizeParam, 10) || DEFAULT_TABLE_PAGE_SIZE
		: DEFAULT_TABLE_PAGE_SIZE;

	// The explorer reports its pagination once on mount, which for a deep link is
	// already what the URL says. Navigating anyway costs a client-side transition
	// on every mount for no state change, so only write when something differs.
	const updateUrlParams = useCallback(
		(newPage: number, newPageSize: number) => {
			const current = searchParams?.toString() ?? "";
			const params = new URLSearchParams(current);
			if (newPage > 1) {
				params.set("page", String(newPage));
			} else {
				params.delete("page");
			}
			if (newPageSize !== DEFAULT_TABLE_PAGE_SIZE) {
				params.set("pageSize", String(newPageSize));
			} else {
				params.delete("pageSize");
			}
			const next = params.toString();
			if (next === current) return;
			router.replace(`${pathname}?${next}`, { scroll: false });
		},
		[router, pathname, searchParams],
	);

	if (selection.error)
		return (
			<div className="space-y-3 p-4">
				<p role="alert" className="text-destructive">
					{selection.error}
				</p>
				<Button onClick={() => selectReference({})}>Open latest main</Button>
			</div>
		);

	return (
		<TableInspector
			appId={appId}
			table={table}
			userScoped={userScoped}
			selector={selection.selector}
			onSelectorChange={selectReference}
			onTableDeleted={onBack}
			page={page}
			pageSize={pageSize}
			onPageChange={updateUrlParams}
			onBack={showBack ? onBack : undefined}
		/>
	);
}

type StudioDetail =
	| { kind: "table"; name: string; userScoped?: boolean }
	| { kind: "ontology"; id: string; userScoped?: boolean }
	| null;

interface DatabaseOverviewProps {
	appId: string;
	searchParams: ReadonlyURLSearchParams;
	/** A table or ontology opened by URL; it takes the page (or the side beside the list). */
	detail: StudioDetail;
	onCloseDetail: () => void;
	/** Lays the home list and the open page side by side. */
	wide: boolean;
	homeLabel?: string;
	menuItems?: React.ReactNode;
}

const SECTION_BODY_CLASS: Record<DataStudioSection, string> = {
	objects: "flex min-h-0 flex-1 flex-col gap-4 p-4 @xl/ds:p-6",
	model: "flex-1 space-y-4 overflow-y-auto p-4 @xl/ds:p-6",
	actions: "flex-1 space-y-4 overflow-y-auto p-4 @xl/ds:p-6",
	sharing: "flex-1 space-y-4 overflow-y-auto p-4 @xl/ds:p-6",
	sources: "flex-1 overflow-y-auto p-4 @xl/ds:p-6 space-y-4",
	queries: "min-h-0 flex-1 p-0",
	forecast: "min-h-0 flex-1 p-0",
};

const DATA_STUDIO_VIEWS = [
	"overview",
	"objects",
	"model",
	"actions",
	"sharing",
	"sources",
	"queries",
	"forecast",
] as const;

type DataStudioView = (typeof DATA_STUDIO_VIEWS)[number];

/** Everything that says which page is open; the home list clears them all before opening one. */
const PAGE_PARAMS = [
	"view",
	"table",
	"overlay",
	"scope",
	"source",
	"forecast",
	"branch",
	"version",
	"tag",
	"page",
	"pageSize",
] as const;

/** Up to this many tables, the home list shows their row and column counts. */
const HOME_SUMMARY_TABLE_LIMIT = 24;

function isDataStudioView(view: string | null): view is DataStudioView {
	return DATA_STUDIO_VIEWS.includes(view as DataStudioView);
}

/** The Sources grid and the delete dialog share one row shape. */
type Table = SourceEntry;

const DatabaseOverview: React.FC<DatabaseOverviewProps> = ({
	appId,
	searchParams,
	detail,
	onCloseDetail,
	wide,
	homeLabel,
	menuItems,
}) => {
	const { t } = useTranslation("settings");
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	const requestOpenAssistant = useAssistantSurface(
		(state) => state.requestOpenAssistant,
	);
	const invalidateTable = useInvalidateOntologyTable();
	const router = useRouter();
	const pathname = usePathname();
	const requestedView = searchParams.get("view");
	const urlView: DataStudioView = isDataStudioView(requestedView)
		? requestedView
		: "overview";
	const [activeView, setActiveViewState] = useState<DataStudioView>(urlView);
	const overviewRootRef = useRef<HTMLDivElement>(null);

	// Keep back/forward navigation and copied deep links authoritative. Tab clicks
	// update this same state synchronously below so the controlled Radix tabs do
	// not snap back while Next is still publishing the new search parameters.
	useEffect(() => {
		setActiveViewState(urlView);
	}, [urlView]);

	// The overview tab is a landing page with its own primary actions — the launcher only crowds it.
	useRequestBotDen(activeView !== "overview", overviewRootRef);

	// Every read on this page is `ReadFiles` OR `ReadDatabase`; the board,
	// connection and action surfaces add one permission each. A denial used to
	// arrive as an empty source grid, which reads as "this project has no data".
	const permissions = useAppPermissions(appId);
	const canReadData = permissions.can(...READ_DATA);
	const canWriteData = permissions.can(...WRITE_DATA);
	const canReadBoards = permissions.can(RolePermissions.ReadBoards);
	const canReadTeam = permissions.can(RolePermissions.ReadTeam);
	const canExecuteEvents = permissions.can(RolePermissions.ExecuteEvents);
	const profileBits = useInvoke(
		backend.bitState.getProfileBits,
		backend.bitState,
		[],
		canReadData && !!backend.profile?.id,
		[backend.profile?.id, backend.profile?.bits],
	);
	const forecastingModels = useMemo(
		() =>
			selectProfileForecastingModels(
				asArray(profileBits.data),
				backend.profile?.bits,
				backend.profile?.hub,
			),
		[profileBits.data, backend.profile?.bits, backend.profile?.hub],
	);
	const projectForecasts = useInvoke(
		backend.queryState.listForecasts,
		backend.queryState,
		[appId, false, 1],
		canReadData && forecastingModels.length === 0,
	);
	const personalForecasts = useInvoke(
		backend.queryState.listForecasts,
		backend.queryState,
		[appId, true, 1],
		canReadData && forecastingModels.length === 0,
	);
	const showForecasts =
		forecastingModels.length > 0 ||
		asArray(projectForecasts.data).length > 0 ||
		asArray(personalForecasts.data).length > 0 ||
		activeView === "forecast";
	// Overlays carrying executable actions are additionally checked against
	// WriteEvents server-side, so authoring one needs both bits.
	const canWriteActions =
		canWriteData && permissions.can(RolePermissions.WriteEvents);

	const [actionBoardsRequested, setActionBoardsRequested] = useState(false);
	const tables = useInvoke(
		backend.dbState.listTables,
		backend.dbState,
		[appId],
		canReadData,
	);
	const userTables = useInvoke(
		backend.dbState.listTablesUser,
		backend.dbState,
		[appId],
		canReadData,
	);
	// Summaries open every table to read its manifest. Sources always shows them; the home list
	// only for a handful of tables, where their row counts cost little. Names arrive first and the
	// rows hydrate.
	const sourcesActive = activeView === "sources";
	const fewTables =
		tables.isSuccess &&
		userTables.isSuccess &&
		asArray(tables.data).length + asArray(userTables.data).length <=
			HOME_SUMMARY_TABLE_LIMIT;
	const summariesWanted = (sourcesActive || fewTables) && canReadData;
	const tableSummaries = useInvoke(
		backend.dbState.listTableSummaries,
		backend.dbState,
		[appId],
		summariesWanted,
	);
	const userTableSummaries = useInvoke(
		backend.dbState.listTableSummaries,
		backend.dbState,
		[appId, true],
		summariesWanted,
	);
	const savedQueries = useInvoke(
		backend.queryState.listSavedQueries,
		backend.queryState,
		[appId],
		canReadData,
	);
	const ontologies = useInvoke(
		backend.graphState.listOverlays,
		backend.graphState,
		[appId],
		canReadData,
	);
	const userOntologies = useInvoke(
		backend.graphState.listOverlays,
		backend.graphState,
		[appId, true],
		activeView === "queries" && canReadData,
	);
	const boards = useInvoke(
		backend.boardState.getBoardSummaries,
		backend.boardState,
		[appId],
		activeView === "actions" && actionBoardsRequested && canReadBoards,
	);
	// Remote/installed ontologies are a first-class data source: they show up as
	// objects, sources, and a query surface — not just in the sharing/model tabs.
	const remoteDataNeeded = activeView !== "actions";
	const appConnections = useInvoke(
		backend.teamState.getAppConnections,
		backend.teamState,
		[appId],
		remoteDataNeeded && canReadTeam,
	);
	const installedOntologies = useInvoke(
		backend.graphState.listRemoteOntologyImports,
		backend.graphState,
		[appId],
		remoteDataNeeded && canReadData,
	);

	const [query, setQuery] = useState<string>("");
	const [facet, setFacet] = useState<SourceFacet>("all");
	const [sortAsc, setSortAsc] = useState<boolean>(true);
	const [setupOpen, setSetupOpen] = useState(false);
	const [designerOpen, setDesignerOpen] = useState(false);
	const [deleteTarget, setDeleteTarget] = useState<Table | null>(null);
	const [deleteConfirm, setDeleteConfirm] = useState("");
	const [deleteError, setDeleteError] = useState<string | null>(null);
	const [deleting, setDeleting] = useState(false);
	const processedTables = useMemo(() => {
		const byName = (summaries: ITableSummary[] | undefined) =>
			new Map(asArray(summaries).map((summary) => [summary.name, summary]));
		const projectSummaries = byName(tableSummaries.data);
		const userSummaries = byName(userTableSummaries.data);

		const projectTables = asArray(tables.data).map(
			(name): Table => ({ name, summary: projectSummaries.get(name) }),
		);
		const userScopedTables = asArray(userTables.data).map(
			(name): Table => ({
				name,
				userScoped: true,
				summary: userSummaries.get(name),
			}),
		);
		return [...projectTables, ...userScopedTables];
	}, [
		tables.data,
		userTables.data,
		tableSummaries.data,
		userTableSummaries.data,
	]);

	const filteredAndSortedTables = useMemo(() => {
		const collator = new Intl.Collator(undefined, {
			numeric: true,
			sensitivity: "base",
		});

		const queryLower = query.trim().toLowerCase();

		return processedTables
			.filter((table) => matchesFacet(table, facet))
			.filter(
				(table) =>
					!queryLower ||
					table.name.toLowerCase().includes(queryLower) ||
					table.summary?.consumers.object_type
						?.toLowerCase()
						.includes(queryLower) ||
					table.summary?.columns.some((column) =>
						column.name.toLowerCase().includes(queryLower),
					),
			)
			.sort((a, b) =>
				sortAsc
					? collator.compare(a.name, b.name)
					: collator.compare(b.name, a.name),
			);
	}, [processedTables, query, sortAsc, facet]);

	const attentionCount = useMemo(
		() => countAttention(processedTables),
		[processedTables],
	);
	// With room for both, the list's first table is open beside it until something else is.
	const firstTable = useMemo(() => {
		const collator = new Intl.Collator(undefined, {
			numeric: true,
			sensitivity: "base",
		});
		return [...processedTables].sort((a, b) =>
			collator.compare(a.name, b.name),
		)[0];
	}, [processedTables]);
	const sectionTitle = (section: DataStudioSection): string => {
		switch (section) {
			case "objects":
				return t("exploreBusinessObjects", "Explore business objects");
			case "model":
				return t("model2", "Model");
			case "actions":
				return t("actions", "Actions");
			case "sharing":
				return t("sharing", "Sharing");
			case "sources":
				return t("sources", "Sources");
			case "queries":
				return t("queries", "Queries");
			case "forecast":
				return t("forecast", "Forecast");
		}
	};

	const navigateToTable = useCallback(
		(tableName: string, userScoped?: boolean) => {
			const params = new URLSearchParams(searchParams?.toString() ?? "");
			params.set("table", tableName);
			if (userScoped) {
				params.set("scope", "user");
			}
			router.push(`${pathname}?${params.toString()}`);
		},
		[router, pathname, searchParams],
	);

	const refreshStudio = useCallback(() => {
		profileBits.refetch();
		projectForecasts.refetch();
		personalForecasts.refetch();
		tables.refetch();
		userTables.refetch();
		ontologies.refetch();
		if (summariesWanted) {
			tableSummaries.refetch();
			userTableSummaries.refetch();
		}
		savedQueries.refetch();
		if (activeView === "actions") boards.refetch();
		if (remoteDataNeeded) {
			appConnections.refetch();
			installedOntologies.refetch();
		}
	}, [
		profileBits.refetch,
		projectForecasts.refetch,
		personalForecasts.refetch,
		tables.refetch,
		userTables.refetch,
		ontologies.refetch,
		tableSummaries.refetch,
		userTableSummaries.refetch,
		savedQueries.refetch,
		boards.refetch,
		appConnections.refetch,
		installedOntologies.refetch,
		activeView,
		remoteDataNeeded,
		summariesWanted,
	]);

	const openRemoteSource = useCallback(
		(importId: string) => {
			const params = new URLSearchParams(searchParams?.toString() ?? "");
			params.set("view", "objects");
			params.set("source", importId);
			router.replace(`${pathname}?${params.toString()}`, { scroll: false });
		},
		[router, pathname, searchParams],
	);

	const navigateToOntology = useCallback(
		(ontologyId: string) => {
			const params = new URLSearchParams(searchParams?.toString() ?? "");
			params.set("overlay", ontologyId);
			router.push(`${pathname}?${params.toString()}`);
		},
		[router, pathname, searchParams],
	);

	const setActiveView = useCallback(
		(view: string) => {
			if (!isDataStudioView(view)) return;
			setActiveViewState(view);
			const params = new URLSearchParams(searchParams?.toString() ?? "");
			if (view === "overview") params.delete("view");
			else params.set("view", view);
			router.replace(`${pathname}?${params.toString()}`, { scroll: false });
		},
		[router, pathname, searchParams],
	);

	// Rows on the home list open their page fresh: whatever was open before closes, and the
	// browser's back returns to the list.
	const openFresh = useCallback(
		(apply: (params: URLSearchParams) => void) => {
			const params = new URLSearchParams(searchParams?.toString() ?? "");
			for (const name of PAGE_PARAMS) params.delete(name);
			apply(params);
			router.push(`${pathname}?${params.toString()}`, { scroll: false });
		},
		[router, pathname, searchParams],
	);
	const openSection = useCallback(
		(view: DataStudioSection) => {
			setActiveViewState(view);
			openFresh((params) => params.set("view", view));
		},
		[openFresh],
	);
	const goHome = useCallback(() => {
		setActiveViewState("overview");
		openFresh(() => {});
	}, [openFresh]);
	const openTableFromHome = useCallback(
		(tableName: string, userScoped?: boolean) =>
			openFresh((params) => {
				params.set("table", tableName);
				if (userScoped) params.set("scope", "user");
			}),
		[openFresh],
	);
	const openOntologyFromHome = useCallback(
		(ontologyId: string) =>
			openFresh((params) => params.set("overlay", ontologyId)),
		[openFresh],
	);

	const setQueryScope = useCallback(
		(userScoped: boolean) => {
			const params = new URLSearchParams(searchParams?.toString() ?? "");
			params.set("view", "queries");
			if (userScoped) params.set("scope", "user");
			else params.delete("scope");
			router.replace(`${pathname}?${params.toString()}`, { scroll: false });
		},
		[router, pathname, searchParams],
	);
	const setForecastScope = useCallback(
		(userScoped: boolean) => {
			const params = new URLSearchParams(searchParams?.toString() ?? "");
			params.set("view", "forecast");
			params.delete("forecast");
			if (userScoped) params.set("scope", "user");
			else params.delete("scope");
			router.replace(`${pathname}?${params.toString()}`, { scroll: false });
		},
		[router, pathname, searchParams],
	);
	const setSavedForecast = useCallback(
		(id?: string) => {
			const params = new URLSearchParams(searchParams?.toString() ?? "");
			params.set("view", "forecast");
			if (id) params.set("forecast", id);
			else params.delete("forecast");
			router.replace(`${pathname}?${params.toString()}`, { scroll: false });
		},
		[router, pathname, searchParams],
	);

	const writeDeniedMessage = t(
		"yourRoleCannotChangeThisProjectsData",
		"Your role cannot change this project's data.",
	);
	const actionWriteDeniedMessage = t(
		"authoringOntologyActionsNeedsEventManagement",
		"Authoring an ontology action also needs permission to manage this project's events.",
	);

	const createOntology = useCallback(
		async (payload: CreateOverlayPayload) => {
			if (!canWriteData) throw new Error(writeDeniedMessage);
			await backend.graphState.createOverlay(appId, payload);
			await ontologies.refetch();
			await invalidate(backend.boardState.getCatalog, [appId]);
			toast.success(`Created ${payload.name}`);
		},
		[
			appId,
			backend.graphState,
			backend.boardState,
			canWriteData,
			invalidate,
			ontologies,
			writeDeniedMessage,
		],
	);

	const saveActions = useCallback(
		async (
			ontologyId: string,
			actions: NonNullable<GraphOverlay["actions"]>,
		) => {
			if (!canWriteActions) throw new Error(actionWriteDeniedMessage);
			const ontology = asArray(ontologies.data).find(
				(candidate) => candidate.id === ontologyId,
			);
			await backend.graphState.updateOverlay(appId, ontologyId, {
				expected_updated_at: ontology?.updated_at,
				actions,
			});
			await ontologies.refetch();
			await invalidate(backend.boardState.getCatalog, [appId]);
			toast.success("Action binding saved");
		},
		[
			actionWriteDeniedMessage,
			appId,
			backend.graphState,
			backend.boardState,
			canWriteActions,
			invalidate,
			ontologies,
		],
	);

	const saveEdges = useCallback(
		async (ontologyId: string, edges: EdgeLabelMapping[]) => {
			if (!canWriteData) throw new Error(writeDeniedMessage);
			// Relationship controls can enqueue several edits in quick succession.
			// Resolve the current concurrency token for each serialized write instead
			// of capturing the ontology list from the render that started the queue.
			const ontology = await backend.graphState.getOverlay(appId, ontologyId);
			await backend.graphState.updateOverlay(appId, ontologyId, {
				expected_updated_at: ontology.updated_at,
				edges,
			});
			// Once the mutation succeeds, a transient refresh failure must not make
			// the editor roll back a relationship that is already persisted.
			await Promise.allSettled([
				ontologies.refetch(),
				invalidate(backend.boardState.getCatalog, [appId]),
			]);
			toast.success("Ontology model saved");
		},
		[
			appId,
			backend.graphState,
			backend.boardState,
			canWriteData,
			invalidate,
			ontologies,
			writeDeniedMessage,
		],
	);

	const updateSharing = useCallback(
		async (
			ontologyId: string,
			patch: Partial<Pick<GraphOverlay, "exposed" | "bindings_enabled">>,
		) => {
			if (!canWriteData) throw new Error(writeDeniedMessage);
			const ontology = asArray(ontologies.data).find(
				(candidate) => candidate.id === ontologyId,
			);
			await backend.graphState.updateOverlay(appId, ontologyId, {
				expected_updated_at: ontology?.updated_at,
				...patch,
			});
			await ontologies.refetch();
			await invalidate(backend.boardState.getCatalog, [appId]);
		},
		[
			appId,
			backend.graphState,
			backend.boardState,
			canWriteData,
			invalidate,
			ontologies,
			writeDeniedMessage,
		],
	);

	const sampleObjects = useCallback(
		(ontologyId: string, objectType: string, limit: number) =>
			backend.graphState.sample(appId, ontologyId, objectType, limit),
		[appId, backend.graphState],
	);

	const sampleRemoteObjects = useCallback(
		(importId: string, objectType: string, limit: number) =>
			backend.graphState.sampleRemoteImport(appId, importId, objectType, limit),
		[appId, backend.graphState],
	);

	const updateObject = useCallback(
		async (
			ontologyId: string,
			objectType: NodeLabelMapping,
			payload: UpdateOntologyObjectPayload,
		) => {
			if (!canWriteData) throw new Error(writeDeniedMessage);
			const result = await backend.graphState.updateObject(
				appId,
				ontologyId,
				payload,
			);
			if (result.outcome === "updated") {
				await invalidateTable(appId, objectType.table);
			}
			return result;
		},
		[
			appId,
			backend.graphState,
			canWriteData,
			invalidateTable,
			writeDeniedMessage,
		],
	);

	const invokeOntologyAction = useCallback(
		async (
			ontologyId: string,
			actionId: string,
			payload: Parameters<typeof backend.graphState.invokeOntologyAction>[3],
			onStatus?: Parameters<typeof backend.graphState.invokeOntologyAction>[4],
		) => {
			if (!canExecuteEvents) {
				throw new Error(
					t(
						"yourRoleCannotRunOntologyActions",
						"Your role cannot run ontology actions on this project.",
					),
				);
			}
			let governedPayload = payload;
			const isOffline = await backend.isOffline(appId);
			const action = asArray(ontologies.data)
				.find((ontology) => ontology.id === ontologyId)
				?.actions?.find((candidate) => candidate.id === actionId);

			if (!isOffline && backend.eventState.checkOAuthRequirements) {
				const prerun = await backend.graphState.prerunOntologyAction(
					appId,
					ontologyId,
					actionId,
				);
				const oauth = await backend.eventState.checkOAuthRequirements(
					appId,
					prerun.oauth_requirements,
				);
				if (oauth.missingProviders.length > 0) {
					window.dispatchEvent(
						new CustomEvent("flow:oauth-required", {
							detail: {
								missingProviders: oauth.missingProviders,
								appId,
								boardId: action?.board_id ?? "",
								nodeId: action?.start_node_id ?? "",
								payload,
							},
						}),
					);
					throw new Error(
						t(
							"oauthAuthorizationIsRequiredCompleteAuthorizationThenConfirmTheActionAgain",
							"OAuth authorization is required. Complete authorization, then confirm the action again.",
						),
					);
				}
				governedPayload = { ...payload, oauth_tokens: oauth.tokens };
			}

			return backend.graphState.invokeOntologyAction(
				appId,
				ontologyId,
				actionId,
				governedPayload,
				onStatus,
			);
		},
		[
			appId,
			backend,
			backend.eventState,
			backend.graphState,
			canExecuteEvents,
			ontologies.data,
			t,
		],
	);

	const loadRemoteOntologies = useCallback(
		(targetAppId: string) =>
			backend.graphState.listRemoteOntologies(appId, targetAppId),
		[appId, backend.graphState],
	);

	const installRemoteOntology = useCallback(
		async (targetAppId: string, ontologyId: string) => {
			if (!canWriteData) throw new Error(writeDeniedMessage);
			await backend.graphState.installRemoteOntology(
				appId,
				targetAppId,
				ontologyId,
			);
			await installedOntologies.refetch();
			await invalidate(backend.boardState.getCatalog, [appId]);
			toast.success("Remote ontology bindings installed");
		},
		[
			appId,
			backend.boardState,
			backend.graphState,
			canWriteData,
			installedOntologies,
			invalidate,
			writeDeniedMessage,
		],
	);

	const uninstallRemoteOntology = useCallback(
		async (targetAppId: string, ontologyId: string) => {
			if (!canWriteData) throw new Error(writeDeniedMessage);
			await backend.graphState.uninstallRemoteOntology(
				appId,
				targetAppId,
				ontologyId,
			);
			await installedOntologies.refetch();
			await invalidate(backend.boardState.getCatalog, [appId]);
			toast.success("Remote ontology bindings uninstalled");
		},
		[
			appId,
			backend.boardState,
			backend.graphState,
			canWriteData,
			installedOntologies,
			invalidate,
			writeDeniedMessage,
		],
	);

	// Pre-warn from the overlays we already hold. The server cascade stays
	// authoritative — this only tells the user what is about to change.
	const referencingOntologies = useMemo(() => {
		if (!deleteTarget) return [];
		const target = normalizeTableName(deleteTarget.name);
		const seen = new Set<string>();
		const names: string[] = [];
		for (const overlay of [
			...asArray(ontologies.data),
			...asArray(userOntologies.data),
		]) {
			if (seen.has(overlay.id)) continue;
			seen.add(overlay.id);
			const matches =
				overlay.nodes.some(
					(node) => normalizeTableName(node.table) === target,
				) ||
				overlay.edges.some((edge) => normalizeTableName(edge.table) === target);
			if (matches) names.push(overlay.name);
		}
		return names;
	}, [deleteTarget, ontologies.data, userOntologies.data]);

	const closeDeleteDialog = useCallback(() => {
		setDeleteTarget(null);
		setDeleteConfirm("");
		setDeleteError(null);
	}, []);

	const dropTable = useCallback(async () => {
		if (!deleteTarget || deleting || !canWriteData) return;
		setDeleting(true);
		setDeleteError(null);
		try {
			const response = await backend.dbState.dropTable(
				appId,
				deleteTarget.name,
				deleteTarget.userScoped,
			);
			// A bodiless 2xx still means the table is gone.
			const result = {
				table_name: response?.table_name ?? deleteTarget.name,
				dropped: response?.dropped ?? true,
				ontologies: asArray(response?.ontologies),
				saved_queries: asArray(response?.saved_queries),
				warnings: asArray(response?.warnings),
			};

			// The catalog exposes tables to boards, and the sources/queries surfaces
			// read both scopes — a table drop invalidates all of them, not just the
			// list the card was rendered from.
			await Promise.allSettled([
				tables.refetch(),
				userTables.refetch(),
				ontologies.refetch(),
				userOntologies.refetch(),
				invalidate(backend.boardState.getCatalog, [appId]),
			]);

			if (searchParams.get("table") === deleteTarget.name) {
				const params = new URLSearchParams(searchParams.toString());
				params.delete("table");
				params.delete("scope");
				params.delete("page");
				params.delete("pageSize");
				router.replace(`${pathname}?${params.toString()}`, { scroll: false });
			}

			const details: string[] = [];
			if (result.ontologies.length > 0) {
				details.push(
					t(
						"lengthOntologvalUpdatedVal2",
						"{{count}} ontologies were updated: {{val2}}",
						{
							count: result.ontologies.length,
							defaultValue_one: "{{count}} ontology was updated: {{val2}}",
							val2: formatList(result.ontologies),
						},
					),
				);
			}
			if (result.saved_queries.length > 0) {
				details.push(
					t(
						"lengthSavedQuervalStillReferenceThisTableAndWillNowFailVal2",
						"{{count}} saved queries still reference this table and will now fail: {{val2}}",
						{
							count: result.saved_queries.length,
							defaultValue_one:
								"{{count}} saved query still references this table and will now fail: {{val2}}",
							val2: formatList(result.saved_queries),
						},
					),
				);
			}
			if (result.warnings.length > 0) {
				details.push(formatList(result.warnings));
			}
			const description = details.length > 0 ? details.join("\n") : undefined;

			if (result.dropped) {
				toast.success(
					t("deletedTableTable_name", 'Deleted table "{{table_name}}"', {
						table_name: result.table_name,
					}),
					{ description },
				);
			} else {
				toast.info(
					t(
						"tableTable_nameNoLongerExisted",
						'Table "{{table_name}}" no longer existed',
						{ table_name: result.table_name },
					),
					{
						description,
					},
				);
			}
			closeDeleteDialog();
		} catch (err) {
			const message = getErrorMessage(err);
			setDeleteError(message);
			toast.error(`Delete table failed: ${message}`);
		} finally {
			setDeleting(false);
		}
	}, [
		appId,
		backend.dbState,
		backend.boardState,
		canWriteData,
		closeDeleteDialog,
		deleteTarget,
		deleting,
		invalidate,
		ontologies,
		pathname,
		router,
		searchParams,
		t,
		tables,
		userOntologies,
		userTables,
	]);

	const clearSearch = useCallback(() => {
		setQuery("");
	}, []);

	const toggleSort = useCallback(() => {
		setSortAsc((prev) => !prev);
	}, []);

	// Every entry point into the two authoring dialogs funnels through here, so
	// a role that cannot write never reaches a wizard whose last step 403s.
	const requestOntologySetup = useCallback(() => {
		if (!canWriteData) {
			toast.error(writeDeniedMessage);
			return;
		}
		setSetupOpen(true);
	}, [canWriteData, writeDeniedMessage]);

	const requestTableDesigner = useCallback(() => {
		if (!canWriteData) {
			toast.error(writeDeniedMessage);
			return;
		}
		setDesignerOpen(true);
	}, [canWriteData, writeDeniedMessage]);

	// Only imports with live bindings are usable as data sources; disabled ones
	// stay visible for management in the sharing/model tabs. Both stay stable
	// across renders so the object explorer does not re-sample on every one.
	const usableImports = useMemo(
		() =>
			asArray(installedOntologies.data).filter(
				(imported) => imported.bindings_enabled,
			),
		[installedOntologies.data],
	);
	const resolveSourceName = useCallback(
		(targetAppId: string) =>
			[
				...asArray(appConnections.data?.incoming),
				...asArray(appConnections.data?.outgoing),
			].find(
				(connection) =>
					connection.target_app_id === targetAppId ||
					connection.source_app_id === targetAppId,
			)?.app_name ?? targetAppId,
		[appConnections.data],
	);

	const isLoading =
		(permissions.isLoading ||
			tables.isLoading ||
			userTables.isLoading ||
			ontologies.isLoading) &&
		!processedTables.length &&
		!(ontologies.data?.length ?? 0);

	// Without the read check the same screen would say "No tables yet" to a role that is
	// simply not allowed to look.
	const lockedPanel = (
		<div className="p-4 @xl/ds:p-6">
			<SectionLockedPanel
				feature={t("dataStudio", "Data Studio")}
				description={t(
					"yourRoleCannotReadThisProjectsTablesAndOntologies",
					"Your role cannot read this project's tables and ontologies, so there is nothing to model, explore or query here.",
				)}
				missing={READ_DATA}
				roleName={permissions.roleName}
			/>
		</div>
	);
	const gate: React.ReactNode = isLoading ? (
		<HomeSkeleton />
	) : !canReadData ? (
		lockedPanel
	) : tables.error && userTables.error && ontologies.error ? (
		<ErrorState onRetry={refreshStudio} />
	) : null;

	const ontologyData = asArray(ontologies.data);
	const connections = [
		...asArray(appConnections.data?.incoming),
		...asArray(appConnections.data?.outgoing),
	];
	const installedData = asArray(installedOntologies.data);

	const failedQueries: { name: string; onRetry: () => void }[] = [];
	if (tables.error) {
		failedQueries.push({
			name: t("projectTables", "project tables"),
			onRetry: () => {
				tables.refetch();
			},
		});
	}
	if (userTables.error) {
		failedQueries.push({
			name: t("userTables", "user tables"),
			onRetry: () => {
				userTables.refetch();
			},
		});
	}
	if (ontologies.error) {
		failedQueries.push({
			name: "ontologies",
			onRetry: () => {
				ontologies.refetch();
			},
		});
	}

	const sectionBody = (view: DataStudioSection): React.ReactNode => {
		switch (view) {
			case "objects":
				return (
					<>
						{!canExecuteEvents && (
							<PermissionNotice
								tone="readOnly"
								title={t(
									"actionsCannotBeRunHere",
									"Actions cannot be run here",
								)}
								description={t(
									"browsingObjectsIsReadonlyForYourRole",
									"You can browse objects, but running an ontology action needs permission to trigger this project's events.",
								)}
								missing={[RolePermissions.ExecuteEvents]}
							/>
						)}
						{!canWriteData && (
							<PermissionNotice
								tone="readOnly"
								title={t("objectsReadOnly", "Objects are read-only")}
								description={t(
									"editingObjectsNeedsWriteAccess",
									"Editing objects needs write access to this project's data.",
								)}
								missing={WRITE_DATA}
							/>
						)}
						<div className="min-h-0 flex-1">
							<ObjectExplorerPanel
								appId={appId}
								ontologies={ontologyData}
								remoteImports={usableImports}
								initialSourceValue={searchParams.get("source") ?? undefined}
								onCreateOntology={requestOntologySetup}
								onSample={sampleObjects}
								onSampleRemote={sampleRemoteObjects}
								onInvokeAction={invokeOntologyAction}
								onUpdateObject={canWriteData ? updateObject : undefined}
								resolveSourceName={resolveSourceName}
							/>
						</div>
					</>
				);
			case "model":
				return (
					<>
						{!canWriteData && (
							<PermissionNotice
								tone="readOnly"
								title={t(
									"theModelIsReadonly",
									"The model is read-only for you",
								)}
								description={writeDeniedMessage}
								missing={WRITE_DATA}
							/>
						)}
						<OntologyModelPanel
							appId={appId}
							ontologies={ontologyData}
							installedOntologies={installedData}
							onCreateOntology={requestOntologySetup}
							onOpenOntology={navigateToOntology}
							onSaveEdges={canWriteData ? saveEdges : undefined}
						/>
					</>
				);
			case "actions":
				return (
					<>
						{!canWriteActions && (
							<PermissionNotice
								tone="readOnly"
								title={t(
									"actionBindingsAreReadonly",
									"Action bindings are read-only for you",
								)}
								description={
									canWriteData ? actionWriteDeniedMessage : writeDeniedMessage
								}
								missing={
									canWriteData ? [RolePermissions.WriteEvents] : WRITE_DATA
								}
							/>
						)}
						{!canReadBoards && (
							<PermissionNotice
								title={t("flowListUnavailable", "Flow list unavailable")}
								description={t(
									"bindingAnActionNeedsToReadThisProjectsFlows",
									"Binding an action needs to read this project's flows, which your role cannot do — the picker stays empty for that reason, not because there are no flows.",
								)}
								missing={[RolePermissions.ReadBoards]}
							/>
						)}
						<OntologyActionsPanel
							ontologies={ontologyData}
							boards={asArray(boards.data)}
							appId={appId}
							onCreateOntology={requestOntologySetup}
							onNeedBoards={() => setActionBoardsRequested(true)}
							onSaveActions={saveActions}
						/>
					</>
				);
			case "sharing":
				return (
					<>
						{!canWriteData && (
							<PermissionNotice
								tone="readOnly"
								title={t("sharingIsReadonly", "Sharing is read-only for you")}
								description={writeDeniedMessage}
								missing={WRITE_DATA}
							/>
						)}
						{!canReadTeam && (
							<PermissionNotice
								title={t(
									"connectedProjectsUnavailable",
									"Connected projects unavailable",
								)}
								description={t(
									"readingThisProjectsConnectionsNeedsTeamAccess",
									"Reading this project's connections needs team access, so the connection list is hidden rather than shown as empty.",
								)}
								missing={[RolePermissions.ReadTeam]}
							/>
						)}
						<OntologySharingPanel
							ontologies={ontologyData}
							connections={connections}
							remoteConnections={asArray(appConnections.data?.outgoing)}
							installedOntologies={installedData}
							installedOntologiesLoading={installedOntologies.isLoading}
							installedOntologiesError={installedOntologies.error?.message}
							onCreateOntology={requestOntologySetup}
							onUpdateOntology={updateSharing}
							onLoadRemoteOntologies={loadRemoteOntologies}
							onInstallRemoteOntology={installRemoteOntology}
							onUninstallRemoteOntology={uninstallRemoteOntology}
						/>
					</>
				);
			case "sources":
				return (
					<>
						<div className="flex flex-wrap items-center justify-between gap-3">
							<div className="min-w-0">
								<h2 className="font-semibold">
									{t("nativeTables", "Native tables")}
								</h2>
								<p className="text-sm text-muted-foreground">
									{t(
										"openASourceToInspectRowsSchemaAndIndexes",
										"Open a source to inspect rows, schema, and indexes.",
									)}
								</p>
							</div>
							<div className="flex items-center gap-2">
								<Button
									variant="ghost"
									size="icon"
									onClick={toggleSort}
									title={t("sortVal", "Sort {{val}}", {
										val: sortAsc ? "descending" : "ascending",
									})}
								>
									{sortAsc ? (
										<ArrowUpAZ className="h-4 w-4" />
									) : (
										<ArrowDownAZ className="h-4 w-4" />
									)}
								</Button>
								<Button
									size="sm"
									disabled={!canWriteData}
									title={canWriteData ? undefined : writeDeniedMessage}
									onClick={requestTableDesigner}
								>
									<Plus className="h-4 w-4" /> {t("newTable", "New table")}
								</Button>
							</div>
						</div>
						{attentionCount > 0 && facet !== "attention" && (
							<div className="flex flex-wrap items-center gap-3 rounded-md border border-amber-500/35 bg-amber-500/10 px-3.5 py-2.5 text-sm">
								<AlertTriangle className="size-4 shrink-0 text-amber-500" />
								<span className="font-semibold">
									{t("countSourcesNeedAttention", {
										defaultValue_one: "{{count}} source needs attention",
										defaultValue_other: "{{count}} sources need attention",
										count: attentionCount,
									})}
								</span>
								<Button
									variant="ghost"
									size="sm"
									className="ml-auto"
									onClick={() => setFacet("attention")}
								>
									{t("showThem", "Show them")}
								</Button>
							</div>
						)}
						<SearchInput
							value={query}
							onChange={setQuery}
							onClear={clearSearch}
						/>
						<SourceFacetBar
							entries={processedTables}
							active={facet}
							onChange={setFacet}
						/>
						<SourceGrid
							appId={appId}
							entries={filteredAndSortedTables}
							loading={tableSummaries.isLoading || userTableSummaries.isLoading}
							searchQuery={query}
							onSelectTable={navigateToTable}
							onRequestDelete={(target) => {
								if (!canWriteData) {
									toast.error(writeDeniedMessage);
									return;
								}
								setDeleteConfirm("");
								setDeleteError(null);
								setDeleteTarget(target);
							}}
							onResolveAlert={(target) =>
								navigateToTable(target.name, target.userScoped)
							}
							onCreate={requestTableDesigner}
						/>
						{usableImports.length > 0 && (
							<div className="space-y-4 pt-4">
								<div>
									<h2 className="flex items-center gap-2 font-semibold">
										<Cloud className="h-4 w-4" />{" "}
										{t("remoteObjects", "Remote objects")}
									</h2>
									<p className="text-sm text-muted-foreground">
										Installed from connected projects. Read-only previews
										resolve live against the source.
									</p>
								</div>
								<div className="grid grid-cols-1 gap-4 @xl/ds:grid-cols-2 @4xl/ds:grid-cols-3">
									{usableImports.map((imported) => (
										<RemoteSourceCard
											key={imported.id}
											name={imported.contract.name}
											sourceName={resolveSourceName(imported.target_app_id)}
											objectCount={imported.contract.nodes.length}
											onOpen={() => openRemoteSource(imported.id)}
										/>
									))}
								</div>
							</div>
						)}
						<ExternalDatabasesSection appId={appId} />
					</>
				);
			case "queries":
				return (
					<>
						<QueryWorkbench
							appId={appId}
							ontologies={
								searchParams.get("scope") === "user"
									? asArray(userOntologies.data)
									: ontologyData
							}
							remoteImports={usableImports}
							resolveSourceName={resolveSourceName}
							projectTables={asArray(tables.data)}
							userTables={asArray(userTables.data)}
							userScoped={searchParams.get("scope") === "user"}
							onScopeChange={setQueryScope}
						/>
					</>
				);
			case "forecast":
				return (
					<>
						<ForecastWorkspace
							appId={appId}
							profileId={backend.profile?.id ?? ""}
							models={forecastingModels}
							projectTables={asArray(tables.data)}
							userTables={asArray(userTables.data)}
							userScoped={searchParams.get("scope") === "user"}
							onScopeChange={setForecastScope}
							canWrite={canWriteData}
							savedForecastId={searchParams.get("forecast") ?? undefined}
							onSavedForecastChange={setSavedForecast}
							onAskFlowPilot={() => requestOpenAssistant()}
						/>
					</>
				);
		}
	};

	const homeTitle = homeLabel ?? t("dataStudio", "Data Studio");
	const selection: DataStudioSelection = detail
		? detail.kind === "table"
			? { kind: "table", name: detail.name, userScoped: detail.userScoped }
			: { kind: "ontology", id: detail.id }
		: activeView === "overview"
			? wide && firstTable
				? {
						kind: "table",
						name: firstTable.name,
						userScoped: firstTable.userScoped,
					}
				: null
			: { kind: "section", section: activeView };
	const home = gate ?? (
		<DataStudioHome
			title={wide ? homeTitle : undefined}
			tables={processedTables}
			ontologies={ontologyData}
			savedQueryCount={asArray(savedQueries.data).length}
			attentionCount={attentionCount}
			showForecasts={showForecasts}
			canWrite={canWriteData}
			writeDeniedMessage={writeDeniedMessage}
			selection={selection}
			onOpenTable={openTableFromHome}
			onOpenOntology={openOntologyFromHome}
			onOpenSection={openSection}
			onNewTable={requestTableDesigner}
			onSetUpOntology={requestOntologySetup}
			onRefresh={refreshStudio}
			menuItems={menuItems}
			notice={
				failedQueries.length > 0 ? (
					<PartialFailureAlert failures={failedQueries} />
				) : undefined
			}
		/>
	);
	const back = wide ? undefined : onCloseDetail;
	const detailNode =
		selection?.kind === "table" ? (
			<div
				className={`flex min-h-0 min-w-0 flex-1 flex-col ${wide ? "pt-4 pl-4" : "px-3 pt-2 pb-3"}`}
			>
				<TableView
					key={`${selection.userScoped ? "user" : "app"}:${selection.name}`}
					table={selection.name}
					appId={appId}
					userScoped={selection.userScoped}
					onBack={detail ? onCloseDetail : goHome}
					showBack={!wide}
				/>
			</div>
		) : selection?.kind === "ontology" ? (
			<OverlayView
				appId={appId}
				overlayId={selection.id}
				userScoped={detail?.userScoped}
				onBack={onCloseDetail}
				showBack={!!back}
			/>
		) : null;
	const sectionNode =
		selection?.kind === "section" ? (
			<div className="flex min-h-0 flex-1 flex-col">
				<DataStudioPageBar
					homeLabel={homeTitle}
					title={sectionTitle(selection.section)}
					onBack={wide ? undefined : goHome}
				/>
				<div
					className={`flex min-h-0 flex-1 flex-col ${SECTION_BODY_CLASS[selection.section]}`}
				>
					{gate ?? sectionBody(selection.section)}
				</div>
			</div>
		) : null;
	const page = detailNode ?? sectionNode;

	return (
		<div ref={overviewRootRef} className="flex h-full min-h-0 min-w-0">
			{wide ? (
				<>
					<aside
						aria-label={homeTitle}
						className="w-88 shrink-0 overflow-y-auto overscroll-contain border-r p-4"
					>
						{home}
					</aside>
					<div className="flex min-w-0 flex-1 flex-col">
						{page ??
							(gate ? null : (
								<DataStudioWelcome
									canWrite={canWriteData}
									onNewTable={requestTableDesigner}
									onSetUpOntology={requestOntologySetup}
								/>
							))}
					</div>
				</>
			) : page ? (
				<div className="flex min-w-0 flex-1 flex-col">{page}</div>
			) : (
				<div className="min-w-0 flex-1 overflow-y-auto overscroll-contain px-4 pt-2 pb-8">
					{home}
				</div>
			)}
			<OntologySetupDialog
				open={setupOpen}
				onOpenChange={setSetupOpen}
				appId={appId}
				tables={processedTables as DataStudioTableInfo[]}
				loadSchema={(table) =>
					backend.dbState.getSchema(appId, table.name, table.userScoped)
				}
				onCreate={createOntology}
			/>
			<TableDesignerDialog
				open={designerOpen}
				onOpenChange={setDesignerOpen}
				appId={appId}
				existingTables={processedTables.map((table) => table.name)}
				onCreated={(name, userScoped) => {
					tables.refetch();
					userTables.refetch();
					navigateToTable(name, userScoped);
				}}
			/>
			<AlertDialog
				open={deleteTarget !== null}
				onOpenChange={(open) => {
					if (deleting) return;
					if (!open) closeDeleteDialog();
				}}
			>
				<AlertDialogContent>
					<AlertDialogHeader>
						<AlertDialogTitle className="flex items-center gap-2">
							<AlertTriangle className="h-5 w-5 text-destructive" />
							{t("delete", "Delete")} {deleteTarget?.name}?
						</AlertDialogTitle>
						<AlertDialogDescription>
							{t(
								"thisPermanentlyDeletesTheTableEveryRowInItItsSchemaAndItsIndexesItCannotBeUndone",
								"This permanently deletes the table, every branch, version, tag and row, its schema and its indexes. It cannot be undone.",
							)}
						</AlertDialogDescription>
					</AlertDialogHeader>
					<div className="space-y-3">
						{referencingOntologies.length > 0 ? (
							<div className="rounded-md border border-destructive/30 bg-destructive/10 p-3 text-sm">
								<p className="font-medium">
									{t("countOntologiesReferenceThisTableAndWillBeUpdated", {
										defaultValue_one:
											"{{count}} ontology references this table and will be updated:",
										defaultValue_other:
											"{{count}} ontologies reference this table and will be updated:",
										count: referencingOntologies.length,
									})}
								</p>
								<p className="mt-1 text-muted-foreground">
									{formatList(referencingOntologies)}
								</p>
							</div>
						) : (
							<p className="text-sm text-muted-foreground">
								{t(
									"anyOntologyMappingOrSavedQueryThatPointsAtThisTableWillBePrunedOrReportedAfterTheDelete",
									"Any ontology mapping or saved query that points at this table will be pruned or reported after the delete.",
								)}
							</p>
						)}
						<div className="grid gap-1.5">
							<Label htmlFor="confirm-drop-table">
								Type{" "}
								<span className="font-mono font-semibold text-foreground">
									{deleteTarget?.name}
								</span>{" "}
								{t("toConfirm", "to confirm")}
							</Label>
							<Input
								id="confirm-drop-table"
								value={deleteConfirm}
								autoComplete="off"
								disabled={deleting}
								placeholder={deleteTarget?.name}
								onChange={(event) => setDeleteConfirm(event.target.value)}
							/>
						</div>
						{deleteError && (
							<p role="alert" className="text-sm text-destructive">
								{deleteError}
							</p>
						)}
					</div>
					<AlertDialogFooter>
						<AlertDialogCancel disabled={deleting}>
							{t("keepTable", "Keep table")}
						</AlertDialogCancel>
						<AlertDialogAction
							className="bg-destructive text-destructive-foreground hover:bg-destructive/90"
							disabled={
								deleting || deleteConfirm !== (deleteTarget?.name ?? "")
							}
							onClick={(event) => {
								event.preventDefault();
								void dropTable();
							}}
						>
							{deleting ? (
								<Loader2 className="h-3.5 w-3.5 animate-spin" />
							) : (
								<Trash2 className="h-3.5 w-3.5" />
							)}
							{t("deleteTable", "Delete table")}
						</AlertDialogAction>
					</AlertDialogFooter>
				</AlertDialogContent>
			</AlertDialog>
		</div>
	);
};

interface SearchInputProps {
	value: string;
	onChange: (value: string) => void;
	onClear: () => void;
}

const SearchInput: React.FC<SearchInputProps> = ({
	value,
	onChange,
	onClear,
}) => (
	<div className="relative max-w-xl">
		<Search className="absolute left-3 top-2.5 h-4 w-4 text-muted-foreground pointer-events-none" />
		<Input
			value={value}
			onChange={(event) => onChange(event.target.value)}
			placeholder={i18next.t("searchTables", "Search tables...")}
			className="pl-9 pr-9"
		/>
		{value && (
			<Button
				variant="ghost"
				size="sm"
				onClick={onClear}
				className="absolute right-1 top-1 h-8 w-8 p-0"
				title={i18next.t("clearSearch", "Clear search")}
			>
				<X className="h-4 w-4" />
			</Button>
		)}
	</div>
);

interface RemoteSourceCardProps {
	name: string;
	sourceName: string;
	objectCount: number;
	onOpen: () => void;
}

const RemoteSourceCard: React.FC<RemoteSourceCardProps> = ({
	name,
	sourceName,
	objectCount,
	onOpen,
}) => {
	const { t } = useTranslation("settings");
	return (
		<Card className="group cursor-pointer overflow-hidden border transition-all duration-200 hover:bg-accent/50 hover:shadow-lg">
			<button
				type="button"
				onClick={onOpen}
				className="h-full w-full p-0 text-left"
				title={t(
					"previewRemoteObjectsName",
					"Preview remote objects: {{name}}",
					{ name },
				)}
			>
				<div className="space-y-5 p-5">
					<div className="flex items-start justify-between gap-3">
						<div className="flex min-w-0 items-center gap-3">
							<div className="shrink-0 rounded-xl bg-sky-500/10 p-2.5 transition-colors group-hover:bg-sky-500/20">
								<Cloud className="h-5 w-5 text-sky-500" />
							</div>
							<div className="min-w-0">
								<h3 className="truncate text-sm font-semibold leading-tight">
									{name}
								</h3>
								<p className="truncate text-xs text-muted-foreground">
									{t("fromSourcename", "from {{sourceName}}", { sourceName })}
								</p>
							</div>
						</div>
						<Badge
							variant="outline"
							className="shrink-0 gap-1 border-sky-500/20 bg-sky-500/10 text-[10px] text-sky-500"
						>
							<Cloud className="h-3 w-3" />
							{t("remote", "Remote")}
						</Badge>
					</div>

					<div className="flex items-center justify-between border-t pt-3 text-xs text-muted-foreground">
						<span>
							{t("countObjects", {
								defaultValue_one: "{{count}} object",
								defaultValue_other: "{{count}} objects",
								count: objectCount,
							})}
						</span>
						<span className="font-medium text-foreground">
							{t("previewObjects", "Preview objects →")}
						</span>
					</div>
				</div>
			</button>
		</Card>
	);
};

const LOADING_ROW_KEYS = ["one", "two", "three", "four", "five"];

const HomeSkeleton: React.FC = () => (
	<output
		aria-label={i18next.t("loading", "Loading")}
		className="flex flex-col gap-5"
	>
		<div className="h-10 animate-pulse rounded-xl bg-muted" />
		<div className="flex flex-col divide-y overflow-hidden rounded-xl border bg-card">
			{LOADING_ROW_KEYS.map((key) => (
				<div key={key} className="flex items-center gap-3 px-3.5 py-3">
					<div className="size-8 animate-pulse rounded-lg bg-muted" />
					<div className="flex flex-1 flex-col gap-1.5">
						<div className="h-3.5 w-32 animate-pulse rounded bg-muted" />
						<div className="h-3 w-20 animate-pulse rounded bg-muted" />
					</div>
				</div>
			))}
		</div>
	</output>
);

/** The right side of a wide Data Studio before the app has any table. */
const DataStudioWelcome: React.FC<{
	canWrite: boolean;
	onNewTable: () => void;
	onSetUpOntology: () => void;
}> = ({ canWrite, onNewTable, onSetUpOntology }) => {
	const { t } = useTranslation("settings");
	return (
		<div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
			<span className="grid size-12 place-items-center rounded-2xl bg-muted text-muted-foreground">
				<Database className="size-5" aria-hidden />
			</span>
			<h2 className="text-lg font-semibold">
				{t("dataHome.welcomeTitle", "No tables yet")}
			</h2>
			<p className="max-w-sm text-sm text-muted-foreground">
				{t(
					"dataHome.welcomeBody",
					"Tables appear here when a flow, a bot or you create one. Business objects, queries and sources are on the left.",
				)}
			</p>
			{canWrite && (
				<div className="flex flex-wrap justify-center gap-2">
					<Button onClick={onNewTable}>
						<Plus className="h-4 w-4" /> {t("newTable", "New table")}
					</Button>
					<Button variant="outline" onClick={onSetUpOntology}>
						{t("dataHome.setUpObjects", "Set up business objects")}
					</Button>
				</div>
			)}
		</div>
	);
};

/**
 * An overlay description is written for a model, not for a header — they run to
 * paragraphs of synonym and formula notes. Shown in full it pushes the canvas
 * down the page, so it stays on one line until asked for.
 */
const OverlayDescription: React.FC<{ description: string }> = ({
	description,
}) => {
	const { t } = useTranslation("settings");
	const [expanded, setExpanded] = useState(false);

	return (
		<div className="flex items-start gap-1">
			<p
				className={`min-w-0 flex-1 text-xs text-muted-foreground ${
					expanded ? "max-h-24 overflow-y-auto pr-1" : "truncate"
				}`}
				title={expanded ? undefined : description}
			>
				{description}
			</p>
			<button
				type="button"
				className="shrink-0 text-xs text-muted-foreground hover:text-foreground transition-colors"
				onClick={() => setExpanded(!expanded)}
			>
				{expanded ? t("less", "Less") : t("more", "More")}
			</button>
		</div>
	);
};

const OverlayView: React.FC<{
	appId: string;
	overlayId: string;
	userScoped?: boolean;
	onBack: () => void;
	/** Off while the home list is visible beside the viewer. */
	showBack?: boolean;
}> = ({ appId, overlayId, userScoped, onBack, showBack = true }) => {
	const { t } = useTranslation("settings");
	const [overlay, setOverlay] = useState<GraphOverlay | null>(null);
	const permissions = useAppPermissions(appId);
	const canWriteData = permissions.can(...WRITE_DATA);

	return (
		<div className="flex flex-col h-full min-h-0">
			<div className="flex items-center gap-3 border-b p-4">
				{showBack && (
					<Button
						variant="ghost"
						size="icon"
						className="shrink-0"
						onClick={onBack}
						aria-label={t("goBack", "Go back")}
					>
						<ArrowLeftIcon className="h-4 w-4" />
					</Button>
				)}
				<div className="min-w-0 flex-1">
					<h2 className="truncate text-lg font-semibold">
						{overlay?.name ?? "Graph Overlay"}
					</h2>
					{overlay?.description && (
						<OverlayDescription description={overlay.description} />
					)}
				</div>
			</div>
			<div className="flex-1 min-h-0">
				<OntologyExplorer
					appId={appId}
					overlayId={overlayId}
					userScoped={userScoped}
					allowCypher
					allowStyleEdit={canWriteData}
					allowPropertyEdit={canWriteData}
					onOverlayLoaded={setOverlay}
					renderError={(message) => (
						<div className="flex h-full items-center justify-center">
							<div className="text-center space-y-2">
								<p className="text-sm text-destructive">{message}</p>
								<Button variant="outline" onClick={onBack}>
									{t("goBack", "Go back")}
								</Button>
							</div>
						</div>
					)}
				/>
			</div>
		</div>
	);
};

const PartialFailureAlert: React.FC<{
	failures: { name: string; onRetry: () => void }[];
}> = ({ failures }) => {
	const { t } = useTranslation("settings");
	const names = failures.map((failure) => failure.name).join(", ");
	const retryAll = useCallback(() => {
		for (const failure of failures) failure.onRetry();
	}, [failures]);
	return (
		<div
			role="alert"
			className="mt-4 flex items-center justify-between gap-3 rounded-lg border border-amber-500/40 bg-amber-500/10 px-4 py-2.5 text-sm"
		>
			<div className="flex items-center gap-2 text-amber-600 dark:text-amber-400">
				<AlertTriangle className="h-4 w-4 shrink-0" />
				<span>
					{t(
						"failedToLoadNamesSomeDataMayBeMissing",
						"Failed to load {{names}}. Some data may be missing.",
						{ names },
					)}
				</span>
			</div>
			<Button
				variant="outline"
				size="sm"
				onClick={retryAll}
				className="shrink-0"
			>
				<RefreshCw className="mr-1.5 h-3.5 w-3.5" />
				{t("retry", "Retry")}
			</Button>
		</div>
	);
};

const ErrorState: React.FC<{ onRetry: () => void }> = ({ onRetry }) => (
	<div className="p-4 @xl/ds:p-6">
		<div className="rounded-lg border bg-card p-5 text-center @xl/ds:p-8">
			<Database className="mx-auto h-10 w-10 text-destructive mb-4" />
			<h3 className="text-lg font-semibold mb-2">
				{i18next.t("failedToLoadTables", "Failed to load tables")}
			</h3>
			<p className="text-sm text-muted-foreground mb-4">
				{i18next.t(
					"thereWasAnErrorLoadingTheDatabaseTables",
					"There was an error loading the database tables.",
				)}
			</p>
			<Button onClick={onRetry}>
				<RefreshCw className="mr-2 h-4 w-4" />
				{i18next.t("tryAgain", "Try again")}
			</Button>
		</div>
	</div>
);

const EmptyState: React.FC<{ onRetry: () => void }> = ({ onRetry }) => (
	<div className="p-4 @xl/ds:p-6">
		<div className="rounded-lg border bg-card p-5 text-center @xl/ds:p-8">
			<Database className="mx-auto h-10 w-10 text-muted-foreground mb-4" />
			<h3 className="text-lg font-semibold mb-2">
				{i18next.t("noTablesFound", "No tables found")}
			</h3>
			<p className="text-sm text-muted-foreground mb-4">
				{i18next.t(
					"thisProjectDoesnapostAppearToHaveAnyDatabaseTablesYet",
					"This project doesn't appear to have any database tables yet.",
				)}
			</p>
			<Button onClick={onRetry}>
				<RefreshCw className="mr-2 h-4 w-4" />
				{i18next.t("refresh", "Refresh")}
			</Button>
		</div>
	</div>
);
