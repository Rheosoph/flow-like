"use client";

import { useTranslation } from "@flow-like/locales";
import { RefreshCw } from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import { useAddModelToProfile } from "../../hooks/use-add-model-to-profile";
import { useSearch } from "../../hooks/use-search-index";
import { isTauri } from "../../lib/platform";
import type { IBit } from "../../lib/schema/bit/bit";
import {
	MODEL_SEARCH_OPTIONS,
	runKind,
	useModelCatalog,
} from "../settings/model-catalog/use-model-catalog";
import { Button } from "../ui/button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogHeader,
	DialogTitle,
} from "../ui/dialog";
import { modelSourceLabel } from "../ui/model-card";
import { ModelDetailDialog } from "../ui/model-detail-dialog";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../ui/select";
import { Skeleton } from "../ui/skeleton";
import {
	CATALOG_KINDS,
	CHAT_ONLY_FILTERS,
	type CatalogEntry,
	type CatalogFilter,
	type CatalogSort,
	catalogKind,
	passesCatalogFilters,
	sortCatalog,
	toggleCatalogFilter,
} from "./catalog-picker-model";
import {
	AutoBanner,
	CatalogFilterChips,
	CatalogKindTabs,
	type CatalogLabels,
	type CatalogPick,
	CatalogPicks,
	CatalogRow,
	CatalogSearch,
	type CatalogTab,
	useCatalogLabels,
} from "./catalog-picker-parts";
import { deriveChatModelModes } from "./chat-model-modes";

const ALL_FILTERS: readonly CatalogFilter[] = [
	"mine",
	"device",
	"hosted",
	"free",
	"images",
	"long",
];
const PAGE = 40;
const ALL_MAKERS = "__all__";

export interface ModelCatalogDialogProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	/** Uses a chat model in the chats; a model not yet in the profile is added to it as well. */
	onUseChatModel: (bit: IBit) => void;
	/** The chat model in use, marked as such. */
	selectedModelId?: string | null;
	/** Offers to stay on Auto from the Chat tab. */
	onKeepAuto?: () => void;
	initialTab?: CatalogTab;
}

/** The model catalog of `/settings/ai` as a picker: search, kinds, filters and a Use action per row. */
export function ModelCatalogDialog({
	open,
	onOpenChange,
	...picker
}: Readonly<ModelCatalogDialogProps>) {
	const { t } = useTranslation("chat");
	return (
		<Dialog open={open} onOpenChange={onOpenChange}>
			<DialogContent className="flex h-[min(780px,calc(100dvh-4rem))] w-[min(1000px,calc(100vw-2rem))] max-w-none flex-col gap-0 overflow-hidden p-0 sm:max-w-none max-sm:inset-0 max-sm:h-dvh max-sm:max-h-dvh max-sm:w-full max-sm:translate-x-0 max-sm:translate-y-0 max-sm:rounded-none max-sm:border-0 max-sm:pt-[var(--fl-safe-top,0px)] max-sm:pb-[var(--fl-safe-bottom,0px)] max-sm:[&>[data-slot=dialog-close]]:top-[calc(var(--fl-safe-top,0px)+0.75rem)] max-sm:[&>[data-slot=dialog-close]]:flex max-sm:[&>[data-slot=dialog-close]]:size-11 max-sm:[&>[data-slot=dialog-close]]:items-center max-sm:[&>[data-slot=dialog-close]]:justify-center max-sm:[&>[data-slot=dialog-close]]:right-1.5">
				<DialogHeader className="sr-only">
					<DialogTitle>{t("models.catalog.title", "Models")}</DialogTitle>
					<DialogDescription>
						{t(
							"models.catalog.description",
							"Find a model for your chats, pictures, voice and search.",
						)}
					</DialogDescription>
				</DialogHeader>
				{open && (
					<CatalogPicker {...picker} onDone={() => onOpenChange(false)} />
				)}
			</DialogContent>
		</Dialog>
	);
}

function useCatalogEntries(webMode: boolean) {
	const { i18n } = useTranslation("chat");
	const catalog = useModelCatalog({ webMode });
	const language = i18n.language;
	const entries = useMemo(
		() =>
			new Map(
				catalog.catalogBits.map((bit): [string, CatalogEntry] => {
					const price = catalog.priceOf(bit);
					return [
						bit.id,
						{
							bit,
							name: bit.meta?.[language]?.name ?? bit.meta?.en?.name ?? bit.id,
							kind: catalogKind(bit),
							run: runKind(bit, price),
							price,
							mine: catalog.isMine(bit),
							maker: modelSourceLabel(bit),
						},
					];
				}),
			),
		[catalog.catalogBits, catalog.priceOf, catalog.isMine, language],
	);
	return { catalog, entries };
}

function useCatalogPicks(
	entries: ReadonlyMap<string, CatalogEntry>,
): CatalogPick[] {
	const { t } = useTranslation("chat");
	return useMemo(() => {
		const chat = [...entries.values()].filter((entry) => entry.kind === "chat");
		const modes = deriveChatModelModes(chat.map((entry) => entry.bit));
		const labels = {
			thorough: t("models.pick.thorough", "Most capable"),
			fast: t("models.pick.fast", "Fastest replies"),
			device: t("models.pick.device", "Private, on this device"),
		};
		return (["thorough", "fast", "device"] as const).flatMap((id) => {
			const entry = modes[id] && entries.get(modes[id].id);
			return entry ? [{ id, label: labels[id], entry }] : [];
		});
	}, [entries, t]);
}

function CatalogPicker({
	onUseChatModel,
	selectedModelId,
	onKeepAuto,
	initialTab = "chat",
	onDone,
}: Readonly<
	Omit<ModelCatalogDialogProps, "open" | "onOpenChange"> & {
		onDone: () => void;
	}
>) {
	const { t } = useTranslation("chat");
	const labels = useCatalogLabels();
	const webMode = !isTauri();
	const { catalog, entries } = useCatalogEntries(webMode);
	const { allows, add } = useAddModelToProfile();
	const [query, setQuery] = useState("");
	const [tab, setTab] = useState<CatalogTab>(initialTab);
	const [filters, setFilters] = useState<ReadonlySet<CatalogFilter>>(
		() => new Set(),
	);
	const [maker, setMaker] = useState(ALL_MAKERS);
	const [sort, setSort] = useState<CatalogSort>("suggested");
	const [limit, setLimit] = useState(PAGE);
	const [detail, setDetail] = useState<IBit | null>(null);
	const [adding, setAdding] = useState<string | null>(null);
	const chatTab = tab === "chat" || tab === "all";
	const activeFilters = useMemo(
		() =>
			new Set(
				[...filters].filter(
					(filter) => chatTab || !CHAT_ONLY_FILTERS.has(filter),
				),
			),
		[filters, chatTab],
	);

	const searched = useSearch(catalog.catalogBits, query, MODEL_SEARCH_OPTIONS);
	const matched = useMemo(
		() =>
			searched
				.map((bit) => entries.get(bit.id))
				.filter(
					(entry): entry is CatalogEntry =>
						!!entry && passesCatalogFilters(entry, activeFilters),
				),
		[searched, entries, activeFilters],
	);
	const tabs = useMemo(() => {
		const present = new Set([...entries.values()].map((entry) => entry.kind));
		return [
			{ id: "all" as const, count: matched.length },
			...CATALOG_KINDS.filter((kind) => present.has(kind)).map((kind) => ({
				id: kind,
				count: matched.filter((entry) => entry.kind === kind).length,
			})),
		];
	}, [entries, matched]);
	const inTab = useMemo(
		() =>
			tab === "all" ? matched : matched.filter((entry) => entry.kind === tab),
		[matched, tab],
	);
	const makers = useMemo(() => {
		const counts = new Map<string, number>();
		for (const entry of inTab)
			counts.set(entry.maker, (counts.get(entry.maker) ?? 0) + 1);
		return [...counts.entries()].sort(
			([a, countA], [b, countB]) => countB - countA || a.localeCompare(b),
		);
	}, [inTab]);
	const listed = useMemo(() => {
		const rows =
			maker === ALL_MAKERS
				? inTab
				: inTab.filter((entry) => entry.maker === maker);
		return query.trim() && sort === "suggested"
			? rows
			: sortCatalog(rows, sort);
	}, [inTab, maker, query, sort]);
	const picks = useCatalogPicks(entries);
	const narrowed =
		!!query.trim() ||
		activeFilters.size > 0 ||
		maker !== ALL_MAKERS ||
		sort !== "suggested";
	const showPicks = tab === "chat" && !narrowed && picks.length > 0;

	const reset = useCallback(() => {
		setQuery("");
		setFilters(new Set());
		setMaker(ALL_MAKERS);
		setSort("suggested");
		setLimit(PAGE);
	}, []);
	const pickTab = useCallback((next: CatalogTab) => {
		setTab(next);
		setMaker(ALL_MAKERS);
		setLimit(PAGE);
		setSort((current) =>
			current === "context" && next !== "chat" && next !== "all"
				? "suggested"
				: current,
		);
	}, []);

	const act = useCallback(
		async (entry: CatalogEntry) => {
			if (entry.kind === "chat") {
				if (!entry.mine && !allows(entry.bit)) return;
				onUseChatModel(entry.bit);
				onDone();
				if (!entry.mine) void add(entry.bit);
				return;
			}
			setAdding(entry.bit.id);
			try {
				await add(entry.bit);
			} finally {
				setAdding(null);
			}
		},
		[allows, add, onUseChatModel, onDone],
	);
	const keepAuto = useMemo(
		() =>
			onKeepAuto
				? () => {
						onKeepAuto();
						onDone();
					}
				: undefined,
		[onKeepAuto, onDone],
	);

	return (
		<div className="flex min-h-0 flex-1 flex-col">
			<div className="flex shrink-0 flex-col gap-3 border-b px-4 pt-5 pb-3 sm:px-6">
				<div className="pr-8">
					<h2 className="m-0 text-xl font-semibold">
						{t("models.catalog.title", "Models")}
					</h2>
					<p className="m-0 mt-1 text-[13px] text-muted-foreground">
						{t(
							"models.catalog.subtitle",
							"{{count}} models for chat, pictures, voice and search. A chat model you use here answers in your chats from now on.",
							{ count: entries.size },
						)}
					</p>
				</div>
				{keepAuto && chatTab && <AutoBanner onKeepAuto={keepAuto} />}
				<CatalogSearch
					value={query}
					count={entries.size}
					onChange={(value) => {
						setQuery(value);
						setLimit(PAGE);
					}}
				/>
				<CatalogKindTabs
					tabs={tabs}
					value={tab}
					labels={labels}
					onChange={pickTab}
				/>
				<CatalogFilterChips
					filters={ALL_FILTERS.filter(
						(filter) => chatTab || !CHAT_ONLY_FILTERS.has(filter),
					)}
					active={activeFilters}
					labels={labels}
					onToggle={(filter) => {
						setFilters((current) => toggleCatalogFilter(current, filter));
						setLimit(PAGE);
					}}
				/>
			</div>
			<div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-2 pt-4 pb-6 sm:px-4">
				{catalog.foundBits.error ? (
					<CatalogError onRetry={() => void catalog.foundBits.refetch()} />
				) : catalog.foundBits.isLoading || !catalog.profile.data ? (
					<CatalogSkeleton />
				) : (
					<>
						{showPicks && (
							<div className="px-2">
								<CatalogPicks
									picks={picks}
									labels={labels}
									onOpen={setDetail}
								/>
							</div>
						)}
						<section aria-labelledby="catalog-list" className="flex flex-col">
							<CatalogListHeader
								title={
									query.trim()
										? t(
												"models.catalog.searchTitle",
												"{{count}} for “{{query}}”",
												{
													count: listed.length,
													query: query.trim(),
												},
											)
										: t("models.catalog.listTitle", "{{kind}} · {{count}}", {
												kind: labels.kind[tab],
												count: listed.length,
											})
								}
								makers={makers}
								maker={maker}
								onMaker={(value) => {
									setMaker(value);
									setLimit(PAGE);
								}}
								sort={sort}
								chatTab={chatTab}
								onSort={setSort}
							/>
							{listed.length === 0 ? (
								<CatalogEmpty onClear={narrowed ? reset : undefined} />
							) : (
								<CatalogRows
									rows={listed.slice(0, limit)}
									total={listed.length}
									labels={labels}
									tiers={catalog.tiers}
									selectedModelId={selectedModelId ?? null}
									adding={adding}
									onOpen={setDetail}
									onAct={(entry) => void act(entry)}
									onMore={() => setLimit((current) => current + PAGE)}
								/>
							)}
						</section>
					</>
				)}
			</div>
			<ModelDetailDialog
				bit={detail}
				priceTier={detail ? catalog.tiers.get(detail.id) : undefined}
				open={detail !== null}
				onOpenChange={(next) => !next && setDetail(null)}
				webMode={webMode}
			/>
		</div>
	);
}

function CatalogListHeader({
	title,
	makers,
	maker,
	onMaker,
	sort,
	chatTab,
	onSort,
}: Readonly<{
	title: string;
	makers: readonly [string, number][];
	maker: string;
	onMaker: (maker: string) => void;
	sort: CatalogSort;
	chatTab: boolean;
	onSort: (sort: CatalogSort) => void;
}>) {
	const { t } = useTranslation("chat");
	const sorts: [CatalogSort, string][] = [
		["suggested", t("models.sort.suggested", "Suggested")],
		["name", t("models.sort.name", "A to Z")],
		["rating", t("models.sort.rating", "Best rated first")],
		["price", t("models.sort.price", "Lowest price first")],
		...(chatTab
			? [
					["context", t("models.sort.context", "Longest documents first")] as [
						CatalogSort,
						string,
					],
				]
			: []),
	];
	return (
		<div className="flex flex-wrap items-center gap-1.5 px-2 pb-2">
			<h3
				id="catalog-list"
				className="m-0 min-w-36 flex-1 text-sm font-semibold"
			>
				{title}
			</h3>
			<Select value={maker} onValueChange={onMaker}>
				<SelectTrigger
					size="sm"
					aria-label={t("models.catalog.maker", "Maker")}
					className="h-8 w-auto max-w-56 text-xs"
				>
					<SelectValue />
				</SelectTrigger>
				<SelectContent className="max-h-80">
					<SelectItem value={ALL_MAKERS}>
						{t("models.catalog.allMakers", "All makers")}
					</SelectItem>
					{makers.map(([name, count]) => (
						<SelectItem key={name} value={name}>
							{name}
							<span className="text-muted-foreground tabular-nums">
								{count}
							</span>
						</SelectItem>
					))}
				</SelectContent>
			</Select>
			<Select
				value={sort}
				onValueChange={(value) => onSort(value as CatalogSort)}
			>
				<SelectTrigger
					size="sm"
					aria-label={t("models.sort.label", "Sort")}
					className="h-8 w-auto text-xs"
				>
					<SelectValue />
				</SelectTrigger>
				<SelectContent>
					{sorts.map(([id, name]) => (
						<SelectItem key={id} value={id}>
							{name}
						</SelectItem>
					))}
				</SelectContent>
			</Select>
		</div>
	);
}

function CatalogRows({
	rows,
	total,
	labels,
	tiers,
	selectedModelId,
	adding,
	onOpen,
	onAct,
	onMore,
}: Readonly<{
	rows: readonly CatalogEntry[];
	total: number;
	labels: CatalogLabels;
	tiers: ReadonlyMap<string, 1 | 2 | 3 | 4>;
	selectedModelId: string | null;
	adding: string | null;
	onOpen: (bit: IBit) => void;
	onAct: (entry: CatalogEntry) => void;
	onMore: () => void;
}>) {
	const { t } = useTranslation("chat");
	const remaining = total - rows.length;
	return (
		<div className="flex flex-col gap-0.5">
			{rows.map((entry) => (
				<CatalogRow
					key={entry.bit.id}
					entry={entry}
					tier={tiers.get(entry.bit.id)}
					labels={labels}
					busy={adding === entry.bit.id}
					action={
						entry.kind === "chat"
							? { kind: "use", inUse: entry.bit.id === selectedModelId }
							: { kind: "add", added: entry.mine }
					}
					onOpen={onOpen}
					onAct={onAct}
				/>
			))}
			{remaining > 0 && (
				<Button
					type="button"
					variant="outline"
					onClick={onMore}
					className="mx-2 mt-2 h-10 text-[13px]"
				>
					{t(
						"models.catalog.showMore",
						"Show {{count}} more · {{shown}} of {{total}} shown",
						{ count: Math.min(PAGE, remaining), shown: rows.length, total },
					)}
				</Button>
			)}
		</div>
	);
}

function CatalogEmpty({ onClear }: Readonly<{ onClear?: () => void }>) {
	const { t } = useTranslation("chat");
	return (
		<div className="flex flex-col items-center gap-2.5 px-4 py-10 text-center">
			<span className="text-[15px] font-semibold">
				{t("models.catalog.empty", "Nothing matches")}
			</span>
			<span className="text-[13px] text-muted-foreground">
				{t(
					"models.catalog.emptyHint",
					"No model here fits this search and these filters.",
				)}
			</span>
			{onClear && (
				<Button type="button" variant="outline" size="sm" onClick={onClear}>
					{t("models.catalog.clear", "Clear search and filters")}
				</Button>
			)}
		</div>
	);
}

function CatalogError({ onRetry }: Readonly<{ onRetry: () => void }>) {
	const { t } = useTranslation("chat");
	return (
		<div
			role="alert"
			className="mx-2 flex items-center justify-between gap-3 rounded-xl border border-destructive/30 p-3 text-sm text-destructive"
		>
			{t("models.catalog.error", "The model catalog could not be loaded.")}
			<Button type="button" variant="outline" size="sm" onClick={onRetry}>
				<RefreshCw aria-hidden className="size-3.5" />
				{t("models.catalog.retry", "Try again")}
			</Button>
		</div>
	);
}

const SKELETON_ROWS = ["a", "b", "c", "d", "e", "f", "g", "h"];

function CatalogSkeleton() {
	return (
		<div className="flex flex-col gap-2 px-2" aria-hidden>
			{SKELETON_ROWS.map((id) => (
				<Skeleton key={id} className="h-14 rounded-xl" />
			))}
		</div>
	);
}
