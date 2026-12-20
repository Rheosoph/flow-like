"use client";

import { useTranslation } from "@flow-like/locales";
import type { TFunction } from "i18next";
import {
	Box,
	ChevronLeft,
	Database,
	GitBranch,
	MoreHorizontal,
	Network,
	Plus,
	RefreshCw,
	Search,
	Share2,
	Sparkles,
	SquareTerminal,
	Table2,
	TrendingUp,
	Workflow,
	X,
} from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import type { GraphOverlay } from "../../../state/backend-state/graph-state";
import { Button } from "../../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "../../ui/dropdown-menu";
import { ListGroup, ListRow } from "../../ui/grouped-list";
import { Input } from "../../ui/input";
import type { SourceEntry } from "./source-cards";

/** The Data Studio pages the home list opens, besides tables and ontologies. */
export type DataStudioSection =
	| "objects"
	| "model"
	| "actions"
	| "sharing"
	| "sources"
	| "queries"
	| "forecast";

/** What is open beside (or instead of) the home list. */
export type DataStudioSelection =
	| { kind: "table"; name: string; userScoped?: boolean }
	| { kind: "ontology"; id: string }
	| { kind: "section"; section: DataStudioSection }
	| null;

export interface DataStudioHomeProps {
	/** Shown as the list's heading; hosts with their own title bar leave it out. */
	title?: string;
	tables: readonly SourceEntry[];
	ontologies: readonly GraphOverlay[];
	savedQueryCount?: number;
	attentionCount: number;
	showForecasts: boolean;
	canWrite: boolean;
	writeDeniedMessage: string;
	selection: DataStudioSelection;
	onOpenTable: (name: string, userScoped?: boolean) => void;
	onOpenOntology: (id: string) => void;
	onOpenSection: (section: DataStudioSection) => void;
	onNewTable: () => void;
	onSetUpOntology: () => void;
	onRefresh: () => void;
	/** Host entries at the end of the ⋯ menu, such as "Open full view". */
	menuItems?: ReactNode;
	/** Above the lists, e.g. a partial-failure alert. */
	notice?: ReactNode;
}

function isSelected(
	selection: DataStudioSelection,
	kind: "table" | "ontology" | "section",
	key: string,
	userScoped?: boolean,
): boolean {
	if (!selection || selection.kind !== kind) return false;
	if (selection.kind === "table")
		return selection.name === key && !!selection.userScoped === !!userScoped;
	if (selection.kind === "ontology") return selection.id === key;
	return selection.section === key;
}

function tableHint(
	entry: SourceEntry,
	t: TFunction<"settings">,
): string | undefined {
	const parts: string[] = [];
	const summary = entry.summary;
	if (summary?.rows !== undefined)
		parts.push(
			t("dataHome.rows", {
				count: summary.rows,
				defaultValue_one: "{{count, number}} row",
				defaultValue_other: "{{count, number}} rows",
			}),
		);
	if (summary && summary.columns.length > 0)
		parts.push(
			t("dataHome.columns", {
				count: summary.columns.length,
				defaultValue_one: "{{count}} column",
				defaultValue_other: "{{count}} columns",
			}),
		);
	if (entry.userScoped) parts.push(t("dataHome.onlyYou", "Only you"));
	return parts.length > 0 ? parts.join(" · ") : undefined;
}

/**
 * Data Studio's first page: the app's tables first, then its business objects (ontologies and
 * the pages that model, act on and share them), then queries, forecasts and sources. Every row
 * opens the full page for it; nothing Data Studio can do lives only behind a tab.
 */
export function DataStudioHome({
	title,
	tables,
	ontologies,
	savedQueryCount,
	attentionCount,
	showForecasts,
	canWrite,
	writeDeniedMessage,
	selection,
	onOpenTable,
	onOpenOntology,
	onOpenSection,
	onNewTable,
	onSetUpOntology,
	onRefresh,
	menuItems,
	notice,
}: Readonly<DataStudioHomeProps>) {
	const { t } = useTranslation("settings");
	const [query, setQuery] = useState("");
	const needle = query.trim().toLowerCase();
	const shownTables = useMemo(() => {
		const collator = new Intl.Collator(undefined, {
			numeric: true,
			sensitivity: "base",
		});
		return tables
			.filter(
				(entry) =>
					!needle ||
					entry.name.toLowerCase().includes(needle) ||
					entry.summary?.columns.some((column) =>
						column.name.toLowerCase().includes(needle),
					),
			)
			.sort((a, b) => collator.compare(a.name, b.name));
	}, [tables, needle]);
	const shownOntologies = useMemo(
		() =>
			ontologies.filter(
				(ontology) => !needle || ontology.name.toLowerCase().includes(needle),
			),
		[ontologies, needle],
	);
	const writeTitle = canWrite ? undefined : writeDeniedMessage;

	return (
		<div className="flex flex-col gap-5">
			<div className="flex flex-col gap-3">
				{title && (
					<h2 className="px-1 text-xl font-semibold tracking-tight">{title}</h2>
				)}
				<div className="flex items-center gap-2">
					<div className="relative min-w-0 flex-1">
						<Search
							className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground"
							aria-hidden
						/>
						<Input
							value={query}
							onChange={(event) => setQuery(event.target.value)}
							placeholder={t("dataHome.search", "Search tables and objects")}
							aria-label={t("dataHome.search", "Search tables and objects")}
							className="h-10 rounded-xl pr-9 pl-9"
						/>
						{query && (
							<Button
								type="button"
								variant="ghost"
								size="icon"
								className="absolute top-1/2 right-1 size-8 -translate-y-1/2"
								onClick={() => setQuery("")}
								aria-label={t("clearSearch", "Clear search")}
							>
								<X className="size-4" aria-hidden />
							</Button>
						)}
					</div>
					<DropdownMenu modal={false}>
						<DropdownMenuTrigger asChild>
							<Button
								type="button"
								variant="ghost"
								size="icon"
								className="size-10 shrink-0 rounded-full"
								aria-label={t("dataHome.more", "More for Data Studio")}
							>
								<MoreHorizontal className="size-5" aria-hidden />
							</Button>
						</DropdownMenuTrigger>
						<DropdownMenuContent align="end" className="min-w-52">
							<DropdownMenuItem
								disabled={!canWrite}
								title={writeTitle}
								onSelect={onNewTable}
							>
								<Plus aria-hidden /> {t("newTable", "New table")}
							</DropdownMenuItem>
							<DropdownMenuItem
								disabled={!canWrite}
								title={writeTitle}
								onSelect={onSetUpOntology}
							>
								<Sparkles aria-hidden />{" "}
								{t("dataHome.setUpObjects", "Set up business objects")}
							</DropdownMenuItem>
							<DropdownMenuItem onSelect={onRefresh}>
								<RefreshCw aria-hidden /> {t("refresh", "Refresh")}
							</DropdownMenuItem>
							{menuItems && (
								<>
									<DropdownMenuSeparator />
									{menuItems}
								</>
							)}
						</DropdownMenuContent>
					</DropdownMenu>
				</div>
				{notice}
			</div>

			<ListGroup
				title={t("dataHome.tables", "Tables")}
				action={
					canWrite && (
						<Button
							type="button"
							variant="ghost"
							size="sm"
							className="h-7 px-2 text-primary hover:text-primary"
							onClick={onNewTable}
						>
							<Plus className="size-3.5" aria-hidden />
							{t("newTable", "New table")}
						</Button>
					)
				}
			>
				{shownTables.length === 0 ? (
					<ListRow
						icon={Table2}
						label={
							needle
								? t("dataHome.noMatch", "Nothing matches “{{query}}”", {
										query: query.trim(),
									})
								: t("dataHome.noTables", "No tables yet")
						}
						hint={
							needle
								? undefined
								: t(
										"dataHome.noTablesHint",
										"Tables appear here when a flow, a bot or you create one.",
									)
						}
					/>
				) : (
					shownTables.map((entry) => (
						<ListRow
							key={`${entry.userScoped ? "user" : "app"}:${entry.name}`}
							icon={Table2}
							label={entry.name}
							hint={tableHint(entry, t)}
							active={isSelected(
								selection,
								"table",
								entry.name,
								entry.userScoped,
							)}
							onOpen={() => onOpenTable(entry.name, entry.userScoped)}
						/>
					))
				)}
			</ListGroup>

			<ListGroup title={t("dataHome.objects", "Business objects")}>
				{ontologies.length === 0 ? (
					<ListRow
						icon={Sparkles}
						label={t("dataHome.setUpObjects", "Set up business objects")}
						hint={t(
							"dataHome.setUpObjectsHint",
							"Pick tables and Data Studio finds the objects and how they connect.",
						)}
						disabled={!canWrite}
						onOpen={onSetUpOntology}
					/>
				) : (
					shownOntologies.map((ontology) => (
						<ListRow
							key={ontology.id}
							icon={Network}
							label={ontology.name}
							hint={[
								t("dataHome.objectCount", {
									count: ontology.nodes.length,
									defaultValue_one: "{{count}} object",
									defaultValue_other: "{{count}} objects",
								}),
								t("dataHome.relationshipCount", {
									count: ontology.edges.length,
									defaultValue_one: "{{count}} relationship",
									defaultValue_other: "{{count}} relationships",
								}),
							].join(" · ")}
							active={isSelected(selection, "ontology", ontology.id)}
							onOpen={() => onOpenOntology(ontology.id)}
						/>
					))
				)}
				<ListRow
					icon={Box}
					label={t("exploreBusinessObjects", "Explore business objects")}
					hint={t(
						"searchAndInspectGeneratedObjectViews",
						"Search and inspect generated object views",
					)}
					active={isSelected(selection, "section", "objects")}
					onOpen={() => onOpenSection("objects")}
				/>
				<ListRow
					icon={GitBranch}
					label={t("model2", "Model")}
					hint={t(
						"reviewTypesLinksMappingsAndHealth",
						"Review types, links, mappings, and health",
					)}
					active={isSelected(selection, "section", "model")}
					onOpen={() => onOpenSection("model")}
				/>
				<ListRow
					icon={Workflow}
					label={t("actions", "Actions")}
					hint={t(
						"bindAnOperationToATypedBoardEntry",
						"Bind an operation to a typed board entry",
					)}
					active={isSelected(selection, "section", "actions")}
					onOpen={() => onOpenSection("actions")}
				/>
				<ListRow
					icon={Share2}
					label={t("sharing", "Sharing")}
					hint={t(
						"shareWithProjectsThroughAppConnections",
						"Share with projects through app connections",
					)}
					active={isSelected(selection, "section", "sharing")}
					onOpen={() => onOpenSection("sharing")}
				/>
			</ListGroup>

			<ListGroup title={t("dataHome.analyse", "Questions and forecasts")}>
				<ListRow
					icon={SquareTerminal}
					label={t("queries", "Queries")}
					hint={t("dataHome.queriesHint", "SQL and saved queries")}
					value={savedQueryCount ? String(savedQueryCount) : undefined}
					active={isSelected(selection, "section", "queries")}
					onOpen={() => onOpenSection("queries")}
				/>
				{showForecasts && (
					<ListRow
						icon={TrendingUp}
						label={t("forecast", "Forecast")}
						hint={t("dataHome.forecastHint", "Predict what a table does next")}
						active={isSelected(selection, "section", "forecast")}
						onOpen={() => onOpenSection("forecast")}
					/>
				)}
			</ListGroup>

			<ListGroup title={t("sources", "Sources")}>
				<ListRow
					icon={Database}
					label={t("dataHome.sourcesLabel", "Table health and connections")}
					hint={t(
						"dataHome.sourcesHint",
						"Indexes, connected apps and external databases",
					)}
					value={
						attentionCount > 0 ? (
							<span className="text-amber-600 dark:text-amber-400">
								{t("dataHome.attention", {
									count: attentionCount,
									defaultValue_one: "{{count}} needs a look",
									defaultValue_other: "{{count}} need a look",
								})}
							</span>
						) : undefined
					}
					active={isSelected(selection, "section", "sources")}
					onOpen={() => onOpenSection("sources")}
				/>
			</ListGroup>
		</div>
	);
}

/** The heading row of a page opened from the home list: back to the list when it isn't beside it. */
export function DataStudioPageBar({
	homeLabel,
	title,
	onBack,
	actions,
}: Readonly<{
	homeLabel: string;
	title: ReactNode;
	/** Absent when the list stays visible beside the page. */
	onBack?: () => void;
	actions?: ReactNode;
}>) {
	return (
		<div className="flex min-h-12 shrink-0 items-center gap-1 border-b px-2 @xl/ds:px-4">
			{onBack && (
				<Button
					type="button"
					variant="ghost"
					className="h-9 max-w-[40%] shrink-0 gap-0.5 rounded-full pr-3 pl-1.5 text-[0.9375rem] font-normal text-primary hover:text-primary"
					onClick={onBack}
				>
					<ChevronLeft className="size-5" aria-hidden />
					<span className="truncate">{homeLabel}</span>
				</Button>
			)}
			<h2
				className={`min-w-0 flex-1 truncate text-base font-semibold ${onBack ? "" : "pl-2"}`}
			>
				{title}
			</h2>
			{actions && (
				<div className="flex shrink-0 items-center gap-1">{actions}</div>
			)}
		</div>
	);
}
