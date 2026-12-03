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
	CardContent,
	CardDescription,
	CardHeader,
	CardTitle,
	Checkbox,
	Input,
	Skeleton,
	Switch,
	cn,
} from "@flow-like/flow-like-ui";
import {
	type AppNames,
	useAppNames,
} from "@flow-like/flow-like-ui/hooks/use-app-names";
import { scanIndexedDatabase } from "@flow-like/flow-like-ui/lib/browser-storage/measure";
import { humanFileSize } from "@flow-like/flow-like-ui/lib/utils";
import {
	WIDGET_STORAGE_DB,
	type WidgetAppUsage,
	clearWidgetStorage,
	groupWidgetStorageByApp,
	summarizeWidgetStorage,
} from "@flow-like/flow-like-ui/lib/widget-storage/store";
import { i18n as i18next, useTranslation } from "@flow-like/locales";
import { invoke } from "@tauri-apps/api/core";
import {
	Archive,
	ArrowLeft,
	Box,
	CheckCircle2,
	Clock3,
	Database,
	FileClock,
	Files,
	FolderKanban,
	HardDrive,
	Info,
	PanelsTopLeft,
	Puzzle,
	RefreshCw,
	Search,
	ShieldCheck,
	Sparkles,
	Trash2,
	TriangleAlert,
} from "lucide-react";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import {
	useInvalidateTauriInvoke,
	useTauriInvoke,
} from "../../../components/useInvoke";

interface StorageItem {
	id: string;
	name: string;
	detail: string;
	sizeBytes: number;
	fileCount: number;
	updatedAtMs?: number;
	deletable: boolean;
}

interface StorageCategory {
	key:
		| "apps"
		| "widgets"
		| "bits"
		| "logs"
		| "offloaded"
		| "browser"
		| "cache"
		| "temporary";
	label: string;
	description: string;
	sizeBytes: number;
	itemCount: number;
	items: StorageItem[];
}

interface LogRetentionPolicy {
	enabled: boolean;
	days: number;
	lastCleanupMs?: number;
}

interface StorageOverview {
	totalBytes: number;
	generatedAtMs: number;
	logRetention: LogRetentionPolicy;
	categories: StorageCategory[];
}

interface DeleteResult {
	deletedItems: number;
	freedBytes: number;
	skippedItems: string[];
}

const CATEGORY_META = {
	apps: {
		icon: FolderKanban,
		color: "bg-sky-500",
		soft: "bg-sky-500/10 text-sky-600 dark:text-sky-400",
	},
	widgets: {
		icon: Puzzle,
		color: "bg-orange-500",
		soft: "bg-orange-500/10 text-orange-600 dark:text-orange-400",
	},
	bits: {
		icon: Box,
		color: "bg-violet-500",
		soft: "bg-violet-500/10 text-violet-600 dark:text-violet-400",
	},
	logs: {
		icon: FileClock,
		color: "bg-amber-500",
		soft: "bg-amber-500/10 text-amber-600 dark:text-amber-400",
	},
	offloaded: {
		icon: Files,
		color: "bg-fuchsia-500",
		soft: "bg-fuchsia-500/10 text-fuchsia-600 dark:text-fuchsia-400",
	},
	browser: {
		icon: PanelsTopLeft,
		color: "bg-cyan-500",
		soft: "bg-cyan-500/10 text-cyan-600 dark:text-cyan-400",
	},
	cache: {
		icon: Database,
		color: "bg-emerald-500",
		soft: "bg-emerald-500/10 text-emerald-600 dark:text-emerald-400",
	},
	temporary: {
		icon: Archive,
		color: "bg-rose-500",
		soft: "bg-rose-500/10 text-rose-600 dark:text-rose-400",
	},
} as const;

const RETENTION_OPTIONS = [7, 14, 30, 60, 90, 180, 365];

const BROWSER_DESCRIPTION =
	"Local preferences and IndexedDB records kept inside Studio's embedded WebView. Sizes are estimates.";

async function estimateBrowserStorage(): Promise<StorageCategory> {
	const estimate = await navigator.storage?.estimate?.().catch(() => undefined);
	return {
		key: "browser",
		label: i18next.t("browserStorage", "Browser storage"),
		description: BROWSER_DESCRIPTION,
		sizeBytes: estimate?.usage ?? 0,
		itemCount: 0,
		items: [],
	};
}

async function inspectBrowserStorage(): Promise<StorageCategory> {
	const items: StorageItem[] = [];
	let measuredBytes = 0;
	try {
		for (let index = 0; index < localStorage.length; index += 1) {
			const key = localStorage.key(index);
			if (!key) continue;
			const value = localStorage.getItem(key) ?? "";
			const sizeBytes = (key.length + value.length) * 2;
			measuredBytes += sizeBytes;
			items.push({
				id: `browser:local:${key}`,
				name: key,
				detail: i18next.t(
					"localPreferenceStoredByTheStudioWebview",
					"Local preference stored by the Studio WebView",
				),
				sizeBytes,
				fileCount: 1,
				deletable: false,
			});
		}
	} catch {
		// localStorage can be unavailable in hardened WebViews.
	}

	const factory =
		typeof indexedDB !== "undefined"
			? (indexedDB as IDBFactory & {
					databases?: () => Promise<Array<{ name?: string; version?: number }>>;
				})
			: undefined;
	if (factory?.databases) {
		const databases = await factory.databases().catch(() => []);
		for (const info of databases) {
			if (!info.name || info.name === WIDGET_STORAGE_DB) continue;
			try {
				const measured = await scanIndexedDatabase(info.name);
				const storeCount = Object.keys(measured.stores).length;
				measuredBytes += measured.bytes;
				items.push({
					id: `browser:idb:${info.name}`,
					name: info.name,
					detail: i18next.t(
						"indexeddbStoresValVal2Records",
						"IndexedDB · {{stores}} {{val}} · {{val2}} records",
						{
							stores: storeCount,
							val: storeCount === 1 ? "store" : "stores",
							val2: measured.records.toLocaleString(),
						},
					),
					sizeBytes: measured.bytes,
					fileCount: measured.records,
					deletable: false,
				});
			} catch {
				items.push({
					id: `browser:idb:${info.name}`,
					name: info.name,
					detail: i18next.t(
						"indexeddbCurrentlyInUse",
						"IndexedDB · currently in use",
					),
					sizeBytes: 0,
					fileCount: 0,
					deletable: false,
				});
			}
		}
	}

	const estimate = await navigator.storage?.estimate?.().catch(() => undefined);
	const originUsage = estimate?.usage ?? 0;
	const otherBytes = Math.max(0, originUsage - measuredBytes);
	if (otherBytes > 0) {
		items.push({
			id: "browser:other",
			name: i18next.t("otherWebviewData", "Other WebView data"),
			detail: i18next.t(
				"browsermanagedStorageNotAttributableToOneDatabase",
				"Browser-managed storage not attributable to one database",
			),
			sizeBytes: otherBytes,
			fileCount: 0,
			deletable: false,
		});
	}
	items.sort((a, b) => b.sizeBytes - a.sizeBytes);
	return {
		key: "browser",
		label: i18next.t("browserStorage", "Browser storage"),
		description: BROWSER_DESCRIPTION,
		sizeBytes: Math.max(measuredBytes, originUsage),
		itemCount: items.length,
		items,
	};
}

function widgetDataCategory(
	apps: readonly WidgetAppUsage[],
	names: AppNames,
): StorageCategory {
	const items = apps.map((usage) => ({
		id: usage.appId,
		name:
			names.appName(usage.appId) ??
			i18next.t("widgetDataUnknownApp", "App {{id}}", {
				id: usage.appId.slice(0, 8),
			}),
		detail: usage.packages
			.map((pkg) => `${pkg.packageId} · ${humanFileSize(pkg.bytes)}`)
			.join(", "),
		sizeBytes: usage.bytes,
		fileCount: usage.entries,
		updatedAtMs: usage.updatedAt,
		deletable: true,
	}));
	return {
		key: "widgets",
		label: i18next.t("widgetData", "Widget data"),
		description: i18next.t(
			"widgetDataDescription",
			"What package widgets keep in Studio's WebView, such as Linux disks or editor caches, per app.",
		),
		sizeBytes: items.reduce((total, item) => total + item.sizeBytes, 0),
		itemCount: items.length,
		items,
	};
}

async function clearWidgetData(items: StorageItem[]): Promise<DeleteResult> {
	let freedBytes = 0;
	for (const item of items) {
		freedBytes += (await clearWidgetStorage({ appId: item.id })).bytes;
	}
	return { deletedItems: items.length, freedBytes, skippedItems: [] };
}

function formatDate(timestamp?: number) {
	if (!timestamp) return "Unknown";
	return new Intl.DateTimeFormat(undefined, {
		dateStyle: "medium",
		timeStyle: "short",
	}).format(new Date(timestamp));
}

function StorageLoading() {
	return (
		<div className="space-y-5">
			<Skeleton className="h-44 w-full rounded-2xl" />
			<div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
				{[
					"apps",
					"bits",
					"logs",
					"offloaded",
					"browser",
					"cache",
					"temporary",
				].map((key) => (
					<Skeleton key={key} className="h-28 rounded-xl" />
				))}
			</div>
			<Skeleton className="h-80 w-full rounded-xl" />
		</div>
	);
}

export default function LocalStoragePage() {
	const { t } = useTranslation("common");
	const overviewQuery = useTauriInvoke<StorageOverview>(
		"get_local_storage_overview",
		{},
	);
	const invalidate = useInvalidateTauriInvoke();
	const [activeCategory, setActiveCategory] =
		useState<StorageCategory["key"]>("logs");
	const [selected, setSelected] = useState<Set<string>>(new Set());
	const [search, setSearch] = useState("");
	const [pendingDelete, setPendingDelete] = useState<StorageItem[] | null>(
		null,
	);
	const [retentionEnabled, setRetentionEnabled] = useState<boolean | null>(
		null,
	);
	const [retentionDays, setRetentionDays] = useState<number | null>(null);
	const [savingPolicy, setSavingPolicy] = useState(false);
	const [deleting, setDeleting] = useState(false);
	const [browserCategory, setBrowserCategory] =
		useState<StorageCategory | null>(null);
	const [browserScanNonce, setBrowserScanNonce] = useState(0);
	const [browserScanning, setBrowserScanning] = useState(false);
	const [browserDetailScanned, setBrowserDetailScanned] = useState(false);
	const appNames = useAppNames();
	const [widgetUsage, setWidgetUsage] = useState<WidgetAppUsage[] | null>(null);

	// Cheap: per-app totals are kept up to date as widgets write; no values are read.
	// biome-ignore lint/correctness/useExhaustiveDependencies: Refresh bumps the nonce to read the totals again
	useEffect(() => {
		let cancelled = false;
		void summarizeWidgetStorage()
			.then(groupWidgetStorageByApp)
			.catch(() => [])
			.then((apps) => {
				if (!cancelled) setWidgetUsage(apps);
			});
		return () => {
			cancelled = true;
		};
	}, [browserScanNonce]);
	const widgetCategory = useMemo(
		() => (widgetUsage ? widgetDataCategory(widgetUsage, appNames) : null),
		[widgetUsage, appNames],
	);

	// Cheap: only estimate the total via navigator.storage.estimate() on load.
	// The heavy per-database cursor scan is deferred until the tab is opened.
	useEffect(() => {
		const generation = browserScanNonce;
		let cancelled = false;
		setBrowserCategory(null);
		setBrowserDetailScanned(false);
		void estimateBrowserStorage().then((result) => {
			if (!cancelled && generation === browserScanNonce) {
				setBrowserCategory(result);
			}
		});
		return () => {
			cancelled = true;
		};
	}, [browserScanNonce]);

	// Lazy: run the full IndexedDB scan only when the user opens the tab,
	// so a large database can never block the initial page load.
	useEffect(() => {
		if (
			activeCategory !== "browser" ||
			browserDetailScanned ||
			browserScanning
		) {
			return;
		}
		const generation = browserScanNonce;
		let cancelled = false;
		setBrowserScanning(true);
		void inspectBrowserStorage()
			.then((result) => {
				if (!cancelled && generation === browserScanNonce) {
					setBrowserCategory(result);
					setBrowserDetailScanned(true);
				}
			})
			.finally(() => {
				if (!cancelled) setBrowserScanning(false);
			});
		return () => {
			cancelled = true;
		};
	}, [activeCategory, browserDetailScanned, browserScanning, browserScanNonce]);

	const overview = overviewQuery.data;
	const categories = useMemo(() => {
		const nativeCategories = [...(overview?.categories ?? [])];
		if (browserCategory) {
			const cacheIndex = nativeCategories.findIndex(
				(entry) => entry.key === "cache",
			);
			nativeCategories.splice(
				cacheIndex < 0 ? nativeCategories.length : cacheIndex,
				0,
				browserCategory,
			);
		}
		if (widgetCategory) {
			const appsIndex = nativeCategories.findIndex(
				(entry) => entry.key === "apps",
			);
			nativeCategories.splice(appsIndex + 1, 0, widgetCategory);
		}
		return nativeCategories;
	}, [browserCategory, overview?.categories, widgetCategory]);
	const totalBytes = categories.reduce(
		(total, entry) => total + entry.sizeBytes,
		0,
	);
	const policy = overview?.logRetention;
	const enabled = retentionEnabled ?? policy?.enabled ?? false;
	const days = retentionDays ?? policy?.days ?? 30;
	const category = categories.find((entry) => entry.key === activeCategory);
	const filteredItems = useMemo(() => {
		const query = search.trim().toLocaleLowerCase();
		if (!query) return category?.items ?? [];
		return (category?.items ?? []).filter(
			(item) =>
				item.name.toLocaleLowerCase().includes(query) ||
				item.detail.toLocaleLowerCase().includes(query) ||
				item.id.toLocaleLowerCase().includes(query),
		);
	}, [category, search]);
	const selectedItems = (category?.items ?? []).filter((item) =>
		selected.has(item.id),
	);
	const selectedBytes = selectedItems.reduce(
		(total, item) => total + item.sizeBytes,
		0,
	);

	const refresh = async () => {
		setBrowserScanNonce((current) => current + 1);
		await invalidate("get_local_storage_overview");
	};

	const changeCategory = (key: StorageCategory["key"]) => {
		setActiveCategory(key);
		setSelected(new Set());
		setSearch("");
	};

	const savePolicy = async (nextEnabled = enabled, nextDays = days) => {
		setSavingPolicy(true);
		try {
			const result = await invoke<DeleteResult>("set_log_retention_policy", {
				policy: { enabled: nextEnabled, days: nextDays },
			});
			setRetentionEnabled(nextEnabled);
			setRetentionDays(nextDays);
			await refresh();
			if (result.deletedItems > 0) {
				toast.success(
					t(
						"removedDeleteditemsOldVal",
						"Removed {{deletedItems}} old {{val}}",
						{
							deletedItems: result.deletedItems,
							val: result.deletedItems === 1 ? "run" : "runs",
						},
					),
					{
						description: t("valFreed", "{{val}} freed", {
							val: humanFileSize(result.freedBytes),
						}),
					},
				);
			} else {
				toast.success(
					nextEnabled
						? t("automaticCleanupEnabled", "Automatic cleanup enabled")
						: t("automaticCleanupDisabled", "Automatic cleanup disabled"),
				);
			}
		} catch (error) {
			toast.error(
				t("couldNotUpdateLogRetention", "Could not update log retention"),
				{
					description: String(error),
				},
			);
		} finally {
			setSavingPolicy(false);
		}
	};

	const deleteItems = async () => {
		if (!pendingDelete?.length || !category) return;
		setDeleting(true);
		try {
			const result =
				category.key === "widgets"
					? await clearWidgetData(pendingDelete)
					: await invoke<DeleteResult>("delete_local_storage_items", {
							category: category.key,
							ids: pendingDelete.map((item) => item.id),
						});
			toast.success(
				t("deletedDeleteditemsVal", "Deleted {{deletedItems}} {{val}}", {
					deletedItems: result.deletedItems,
					val: result.deletedItems === 1 ? "item" : "items",
				}),
				{
					description: `${humanFileSize(result.freedBytes)} freed from this device`,
				},
			);
			if (result.skippedItems.length) {
				toast.warning(
					t(
						"lengthItemsCouldNotBeDeleted",
						"{{length}} item(s) could not be deleted",
						{ length: result.skippedItems.length },
					),
				);
			}
			setSelected(new Set());
			setPendingDelete(null);
			await refresh();
		} catch (error) {
			toast.error(
				t(
					"couldNotDeleteTheSelectedFiles",
					"Could not delete the selected files",
				),
				{
					description: String(error),
				},
			);
		} finally {
			setDeleting(false);
		}
	};

	if (overviewQuery.isLoading) {
		return (
			<div className="h-full overflow-auto px-1 pb-6">
				<div className="mx-auto max-w-screen-2xl space-y-6">
					<PageHeader refreshing={false} onRefresh={() => {}} />
					<StorageLoading />
				</div>
			</div>
		);
	}

	if (overviewQuery.isError || !overview) {
		return (
			<div className="flex h-full items-center justify-center">
				<Card className="max-w-md text-center">
					<CardHeader>
						<div className="mx-auto mb-2 flex size-11 items-center justify-center rounded-full bg-destructive/10 text-destructive">
							<TriangleAlert className="size-5" />
						</div>
						<CardTitle>
							{t("storageCouldntBeInspected", "Storage couldn’t be inspected")}
						</CardTitle>
						<CardDescription>
							{t(
								"studioCouldNotReadOneOrMoreLocalStorageDirectories",
								"Studio could not read one or more local storage directories.",
							)}
						</CardDescription>
					</CardHeader>
					<CardContent>
						<Button onClick={refresh}>{t("tryAgain", "Try again")}</Button>
					</CardContent>
				</Card>
			</div>
		);
	}

	return (
		<div className="h-full overflow-auto px-1 pb-8">
			<div className="mx-auto max-w-screen-2xl space-y-5">
				<PageHeader refreshing={overviewQuery.isFetching} onRefresh={refresh} />

				<section className="relative overflow-hidden rounded-2xl border bg-gradient-to-br from-card via-card to-primary/[0.07] p-5 shadow-sm md:p-7">
					<div className="pointer-events-none absolute -right-24 -top-28 size-80 rounded-full bg-primary/10 blur-3xl" />
					<div className="relative grid items-center gap-8 lg:grid-cols-[minmax(0,1fr)_auto]">
						<div className="space-y-5">
							<div className="flex items-start gap-3">
								<div className="flex size-11 shrink-0 items-center justify-center rounded-xl bg-primary text-primary-foreground shadow-sm">
									<HardDrive className="size-5" />
								</div>
								<div>
									<p className="text-sm font-medium text-muted-foreground">
										{t("usedByFlowlikeStudio", "Used by Flow-Like Studio")}
									</p>
									<p className="text-4xl font-semibold tracking-tight md:text-5xl">
										{humanFileSize(totalBytes)}
									</p>
								</div>
							</div>
							<div className="grid gap-x-7 gap-y-3 sm:grid-cols-2 lg:grid-cols-3">
								{categories.map((entry) => {
									const meta = CATEGORY_META[entry.key];
									return (
										<button
											type="button"
											key={entry.key}
											onClick={() => changeCategory(entry.key)}
											className="group flex min-w-0 items-center gap-2 text-left"
										>
											<span
												className={cn("size-2.5 rounded-full", meta.color)}
											/>
											<span className="truncate text-sm text-muted-foreground group-hover:text-foreground">
												{entry.label}
											</span>
											<span className="ml-auto text-sm font-semibold tabular-nums">
												{humanFileSize(entry.sizeBytes)}
											</span>
										</button>
									);
								})}
							</div>
						</div>
						<div className="hidden size-36 rounded-full border-[14px] border-primary/10 p-3 lg:flex lg:items-center lg:justify-center">
							<div className="flex size-full flex-col items-center justify-center rounded-full bg-background/80 text-center shadow-inner">
								<span className="text-lg font-semibold">
									{categories.reduce((sum, item) => sum + item.itemCount, 0)}
								</span>
								<span className="text-xs text-muted-foreground">
									{t("storedItems", "stored items")}
								</span>
							</div>
						</div>
					</div>
				</section>

				<div className="grid gap-5 xl:grid-cols-[minmax(0,1fr)_360px]">
					<div className="min-w-0 space-y-5">
						<div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4 2xl:grid-cols-8">
							{categories.map((entry) => {
								const meta = CATEGORY_META[entry.key];
								const Icon = meta.icon;
								return (
									<button
										type="button"
										key={entry.key}
										onClick={() => changeCategory(entry.key)}
										className={cn(
											"rounded-xl border bg-card p-4 text-left shadow-xs transition-all hover:-translate-y-0.5 hover:shadow-md",
											activeCategory === entry.key &&
												"border-primary ring-2 ring-primary/15",
										)}
									>
										<div
											className={cn(
												"mb-4 flex size-9 items-center justify-center rounded-lg",
												meta.soft,
											)}
										>
											<Icon className="size-4.5" />
										</div>
										<p className="truncate text-sm font-medium">
											{entry.label}
										</p>
										<div className="mt-1 flex items-baseline justify-between gap-2">
											<p className="text-lg font-semibold tabular-nums">
												{humanFileSize(entry.sizeBytes)}
											</p>
											<p className="text-xs text-muted-foreground">
												{t("itemcountItems", "{{itemCount}} items", {
													itemCount: entry.itemCount,
												})}
											</p>
										</div>
									</button>
								);
							})}
						</div>

						<Card className="overflow-hidden">
							<CardHeader className="border-b bg-muted/20 pb-4">
								<div className="flex flex-col gap-4 sm:flex-row sm:items-end sm:justify-between">
									<div>
										<div className="flex items-center gap-2">
											<CardTitle>{category?.label}</CardTitle>
											<Badge variant="secondary">
												{category?.itemCount ?? 0}
											</Badge>
										</div>
										<CardDescription className="mt-1 max-w-2xl">
											{category?.description}
										</CardDescription>
									</div>
									{selectedItems.length > 0 && (
										<Button
											variant="destructive"
											size="sm"
											onClick={() => setPendingDelete(selectedItems)}
										>
											<Trash2 />
											{`Delete ${selectedItems.length} ·`}{" "}
											{humanFileSize(selectedBytes)}
										</Button>
									)}
								</div>
								<div className="relative mt-1">
									<Search className="absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
									<Input
										value={search}
										onChange={(event) => setSearch(event.target.value)}
										placeholder={t("searchVal", "Search {{val}}", {
											val: category?.label.toLocaleLowerCase() ?? "files",
										})}
										className="pl-9"
									/>
								</div>
							</CardHeader>
							<CardContent className="p-0">
								{activeCategory === "browser" &&
								browserScanning &&
								filteredItems.length === 0 ? (
									<div className="flex min-h-56 flex-col items-center justify-center px-6 text-center">
										<div className="mb-3 flex size-11 items-center justify-center rounded-full bg-muted text-muted-foreground">
											<RefreshCw className="size-5 animate-spin" />
										</div>
										<p className="font-medium">
											{t("scanningBrowserStorage", "Scanning browser storage…")}
										</p>
										<p className="mt-1 text-sm text-muted-foreground">
											{t(
												"measuringIndexeddbRecordsInThisWebview",
												"Measuring IndexedDB records in this WebView.",
											)}
										</p>
									</div>
								) : filteredItems.length === 0 ? (
									<div className="flex min-h-56 flex-col items-center justify-center px-6 text-center">
										<div className="mb-3 flex size-11 items-center justify-center rounded-full bg-muted text-muted-foreground">
											<CheckCircle2 className="size-5" />
										</div>
										<p className="font-medium">
											{search
												? t("noMatchingItems", "No matching items")
												: t("nothingStoredHere", "Nothing stored here")}
										</p>
										<p className="mt-1 text-sm text-muted-foreground">
											{search
												? t("tryADifferentSearch", "Try a different search.")
												: t(
														"thisCategoryIsAlreadyClean",
														"This category is already clean.",
													)}
										</p>
									</div>
								) : (
									<div className="divide-y">
										<div className="grid grid-cols-[32px_minmax(0,1fr)_100px_138px_40px] items-center gap-3 px-4 py-2.5 text-xs font-medium uppercase tracking-wide text-muted-foreground max-md:grid-cols-[32px_minmax(0,1fr)_88px_40px]">
											<Checkbox
												aria-label={t(
													"selectAllVisibleItems",
													"Select all visible items",
												)}
												checked={
													filteredItems.filter((item) => item.deletable)
														.length > 0 &&
													filteredItems
														.filter((item) => item.deletable)
														.every((item) => selected.has(item.id))
												}
												onCheckedChange={(checked) => {
													const next = new Set(selected);
													for (const item of filteredItems.filter(
														(entry) => entry.deletable,
													)) {
														if (checked) next.add(item.id);
														else next.delete(item.id);
													}
													setSelected(next);
												}}
											/>
											<span>{t("item", "Item")}</span>
											<span className="text-right">{t("size", "Size")}</span>
											<span className="text-right max-md:hidden">
												{t("lastChanged", "Last changed")}
											</span>
											<span />
										</div>
										{filteredItems.map((item) => (
											<div
												key={item.id}
												className="grid grid-cols-[32px_minmax(0,1fr)_100px_138px_40px] items-center gap-3 px-4 py-3.5 transition-colors hover:bg-muted/30 max-md:grid-cols-[32px_minmax(0,1fr)_88px_40px]"
											>
												<Checkbox
													aria-label={`Select ${item.name}`}
													checked={selected.has(item.id)}
													disabled={!item.deletable}
													onCheckedChange={(checked) => {
														const next = new Set(selected);
														if (checked) next.add(item.id);
														else next.delete(item.id);
														setSelected(next);
													}}
												/>
												<div className="min-w-0">
													<div className="flex items-center gap-2">
														<p className="truncate text-sm font-medium">
															{item.name}
														</p>
														{!item.deletable && (
															<Badge variant="outline">
																{activeCategory === "browser" ||
																activeCategory === "offloaded" ||
																activeCategory === "cache"
																	? "Managed"
																	: "In use"}
															</Badge>
														)}
													</div>
													<p className="mt-0.5 truncate text-xs text-muted-foreground">
														{item.detail}
													</p>
												</div>
												<p className="text-right text-sm font-medium tabular-nums">
													{humanFileSize(item.sizeBytes)}
												</p>
												<p className="text-right text-xs text-muted-foreground max-md:hidden">
													{formatDate(item.updatedAtMs)}
												</p>
												<Button
													variant="ghost"
													size="icon"
													disabled={!item.deletable}
													aria-label={`Delete ${item.name}`}
													onClick={() => setPendingDelete([item])}
													className="size-8 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
												>
													<Trash2 className="size-4" />
												</Button>
											</div>
										))}
									</div>
								)}
							</CardContent>
						</Card>
					</div>

					<aside className="space-y-5">
						<Card className="overflow-hidden border-amber-500/25">
							<div className="h-1 bg-gradient-to-r from-amber-400 via-orange-400 to-rose-400" />
							<CardHeader>
								<div className="flex items-start justify-between gap-4">
									<div className="flex gap-3">
										<div className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-amber-500/10 text-amber-600 dark:text-amber-400">
											<Sparkles className="size-4.5" />
										</div>
										<div>
											<CardTitle className="text-base">
												{t("automaticLogCleanup", "Automatic log cleanup")}
											</CardTitle>
											<CardDescription className="mt-1">
												{"Keep debug runs from growing unnoticed."}
											</CardDescription>
										</div>
									</div>
									<Switch
										checked={enabled}
										disabled={savingPolicy}
										onCheckedChange={(checked) => {
											setRetentionEnabled(checked);
											void savePolicy(checked, days);
										}}
										aria-label={t(
											"automaticallyDeleteOldRunLogs",
											"Automatically delete old run logs",
										)}
									/>
								</div>
							</CardHeader>
							<CardContent className="space-y-4">
								<div
									className={cn(
										"space-y-2 transition-opacity",
										!enabled && "opacity-50",
									)}
								>
									<label
										htmlFor="retention-days"
										className="text-sm font-medium"
									>
										{t("deleteRunLogsOlderThan", "Delete run logs older than")}
									</label>
									<div className="grid grid-cols-4 gap-2">
										{RETENTION_OPTIONS.slice(0, 4).map((option) => (
											<Button
												key={option}
												type="button"
												variant={days === option ? "default" : "outline"}
												size="sm"
												disabled={!enabled || savingPolicy}
												onClick={() => {
													setRetentionDays(option);
													void savePolicy(enabled, option);
												}}
											>{`${option}d`}</Button>
										))}
									</div>
									<div className="flex items-center gap-2">
										<Input
											id="retention-days"
											type="number"
											min={1}
											max={3650}
											value={days}
											disabled={!enabled || savingPolicy}
											onChange={(event) => {
												const parsed = Number.parseInt(event.target.value, 10);
												if (!Number.isNaN(parsed)) {
													setRetentionDays(Math.max(1, Math.min(3650, parsed)));
												}
											}}
										/>
										<Button
											variant="secondary"
											disabled={
												!enabled || savingPolicy || days === policy?.days
											}
											onClick={() => savePolicy(enabled, days)}
										>
											{t("save", "Save")}
										</Button>
									</div>
								</div>
								<div className="flex gap-2.5 rounded-lg bg-muted/60 p-3 text-xs text-muted-foreground">
									<ShieldCheck className="mt-0.5 size-4 shrink-0 text-foreground" />
									<p>
										{t(
											"onlyCompletedLocalRunLogsAreRemovedAppsBoardsAndActiveRunsAreNeverPartOfAutomaticCleanup",
											"Only completed local run logs are removed. Apps, boards, and active runs are never part of automatic cleanup.",
										)}
									</p>
								</div>
								{policy?.lastCleanupMs && (
									<p className="flex items-center gap-1.5 text-xs text-muted-foreground">
										<Clock3 className="size-3.5" />{" "}
										{t("lastChecked", "Last checked")}{" "}
										{formatDate(policy.lastCleanupMs)}
									</p>
								)}
							</CardContent>
						</Card>

						<div className="rounded-xl border border-dashed bg-muted/20 p-4">
							<div className="flex gap-3">
								<Info className="mt-0.5 size-4 shrink-0 text-primary" />
								<div className="space-y-1">
									<p className="text-sm font-medium">
										{t(
											"everythingShownHereIsLocal",
											"Everything shown here is local",
										)}
									</p>
									<p className="text-xs leading-relaxed text-muted-foreground">
										{t(
											"thisPageInspectsFilesOnThisDeviceOnlyItDoesNotCountOrDeleteCloudData",
											"This page inspects files on this device only. It does not count or delete cloud data.",
										)}
									</p>
								</div>
							</div>
						</div>
					</aside>
				</div>
			</div>

			<AlertDialog
				open={pendingDelete !== null}
				onOpenChange={(open) => !open && setPendingDelete(null)}
			>
				<AlertDialogContent>
					<AlertDialogHeader>
						<AlertDialogTitle>
							{t("delete", "Delete")} {pendingDelete?.length ?? 0} local{" "}
							{t("items", {
								defaultValue_one: "item?",
								defaultValue_other: "items?",
								count: pendingDelete?.length,
							})}
						</AlertDialogTitle>
						<AlertDialogDescription>
							{t("thisWillPermanentlyRemove", "This will permanently remove")}{" "}
							{humanFileSize(
								pendingDelete?.reduce((sum, item) => sum + item.sizeBytes, 0) ??
									0,
							)}{" "}
							{"from this device."}
							{activeCategory === "apps" &&
								t(
									"deletedAppsAndTheirLocalProjectFilesCannotBeRecovered",
									"Deleted apps and their local project files cannot be recovered.",
								)}
							{activeCategory === "bits" &&
								t(
									"downloadedBitsCanBeDownloadedAgainWhenNeeded",
									"Downloaded bits can be downloaded again when needed.",
								)}
						</AlertDialogDescription>
					</AlertDialogHeader>
					<AlertDialogFooter>
						<AlertDialogCancel disabled={deleting}>
							{t("cancel", "Cancel")}
						</AlertDialogCancel>
						<AlertDialogAction
							disabled={deleting}
							onClick={(event) => {
								event.preventDefault();
								void deleteItems();
							}}
							className="bg-destructive text-white hover:bg-destructive/90"
						>
							{deleting
								? "Deleting…"
								: t("deletePermanently", "Delete permanently")}
						</AlertDialogAction>
					</AlertDialogFooter>
				</AlertDialogContent>
			</AlertDialog>
		</div>
	);
}

function PageHeader({
	refreshing,
	onRefresh,
}: {
	refreshing: boolean;
	onRefresh: () => void | Promise<void>;
}) {
	const { t } = useTranslation("common");
	return (
		<div className="flex items-start justify-between gap-4 pt-1">
			<div>
				<Link
					href="/settings"
					className="mb-2 inline-flex items-center gap-1.5 text-sm text-muted-foreground transition-colors hover:text-foreground"
				>
					<ArrowLeft className="size-4" /> {t("settings", "Settings")}
				</Link>
				<h1 className="text-3xl font-bold tracking-tight">
					{t("localStorage", "Local storage")}
				</h1>
				<p className="mt-1 text-muted-foreground">
					{t(
						"understandWhatStudioKeepsOnThisDeviceAndTakeControlOfIt",
						"Understand what Studio keeps on this device and take control of it.",
					)}
				</p>
			</div>
			<Button
				variant="outline"
				size="sm"
				onClick={onRefresh}
				disabled={refreshing}
			>
				<RefreshCw className={cn(refreshing && "animate-spin")} />{" "}
				{t("refresh", "Refresh")}
			</Button>
		</div>
	);
}
