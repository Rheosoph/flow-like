"use client";

import { useTranslation } from "@flow-like/locales";
import {
	CameraIcon,
	EllipsisIcon,
	FolderOpenIcon,
	FolderPlusIcon,
	FolderUpIcon,
	LayoutGridIcon,
	ListIcon,
	LockIcon,
	PlusIcon,
	RefreshCwIcon,
	SearchIcon,
	UploadIcon,
} from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { cn } from "../../lib/utils";
import { Button } from "../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuRadioGroup,
	DropdownMenuRadioItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { Input } from "../ui/input";

export type StorageSortField = "name" | "date" | "size" | "type";
export type StorageSortOrder = "asc" | "desc";
export type StorageViewMode = "list" | "grid";

export interface StorageAddActions {
	onUploadFiles: () => void;
	onUploadFolder: () => void;
	/** Opens the camera; offered only on touch screens. */
	onTakePhoto?: () => void;
	/** Write-once upload; present only where locked storage is on and writable. */
	onLockedUpload?: () => void;
	onNewFolder: () => void;
}

function useCoarsePointer() {
	const [coarse, setCoarse] = useState(false);
	useEffect(() => {
		if (typeof window === "undefined" || !window.matchMedia) return;
		const query = window.matchMedia("(pointer: coarse)");
		const update = () => setCoarse(query.matches);
		update();
		query.addEventListener?.("change", update);
		return () => query.removeEventListener?.("change", update);
	}, []);
	return coarse;
}

function isSortField(value: string): value is StorageSortField {
	return ["name", "date", "size", "type"].includes(value);
}

function AddMenu({ actions }: Readonly<{ actions: StorageAddActions }>) {
	const { t } = useTranslation("common");
	const coarse = useCoarsePointer();
	return (
		<DropdownMenu>
			<DropdownMenuTrigger asChild>
				<Button size="sm" className="h-9 shrink-0 gap-1.5 rounded-full px-3.5">
					<PlusIcon className="size-4" aria-hidden />
					{t("storageBrowser.add", "Add")}
				</Button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align="end" className="min-w-52">
				<DropdownMenuItem onSelect={actions.onUploadFiles}>
					<UploadIcon className="size-4" aria-hidden />
					{t("storageBrowser.uploadFiles", "Upload files")}
				</DropdownMenuItem>
				<DropdownMenuItem onSelect={actions.onUploadFolder}>
					<FolderUpIcon className="size-4" aria-hidden />
					{t("storageBrowser.uploadFolder", "Upload folder")}
				</DropdownMenuItem>
				{coarse && actions.onTakePhoto && (
					<DropdownMenuItem onSelect={actions.onTakePhoto}>
						<CameraIcon className="size-4" aria-hidden />
						{t("storageBrowser.takePhoto", "Take photo")}
					</DropdownMenuItem>
				)}
				{actions.onLockedUpload && (
					<DropdownMenuItem
						onSelect={actions.onLockedUpload}
						className="items-start"
					>
						<LockIcon className="mt-0.5 size-4" aria-hidden />
						<span className="flex flex-col">
							{t("storageBrowser.lockedUpload", "Locked upload")}
							<span className="text-xs text-muted-foreground">
								{t(
									"storageBrowser.lockedUploadHint",
									"Write-once and versioned",
								)}
							</span>
						</span>
					</DropdownMenuItem>
				)}
				<DropdownMenuSeparator />
				<DropdownMenuItem onSelect={actions.onNewFolder}>
					<FolderPlusIcon className="size-4" aria-hidden />
					{t("storageBrowser.newFolder", "New folder")}
				</DropdownMenuItem>
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

function MoreMenu({
	sortBy,
	sortOrder,
	viewMode,
	refreshing,
	onSortBy,
	onSortOrder,
	onViewMode,
	onRefresh,
	menuItems,
}: Readonly<{
	sortBy: StorageSortField;
	sortOrder: StorageSortOrder;
	viewMode: StorageViewMode;
	refreshing?: boolean;
	onSortBy: (field: StorageSortField) => void;
	onSortOrder: (order: StorageSortOrder) => void;
	onViewMode: (mode: StorageViewMode) => void;
	onRefresh: () => void;
	menuItems?: ReactNode;
}>) {
	const { t } = useTranslation("common");
	return (
		<DropdownMenu>
			<DropdownMenuTrigger asChild>
				<Button
					variant="ghost"
					size="icon"
					className="size-9 shrink-0 rounded-full"
					aria-label={t("storageBrowser.more", "More file options")}
				>
					<EllipsisIcon className="size-4" aria-hidden />
				</Button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align="end" className="min-w-52">
				<DropdownMenuLabel className="text-xs text-muted-foreground">
					{t("storageBrowser.sortBy", "Sort by")}
				</DropdownMenuLabel>
				<DropdownMenuRadioGroup
					value={sortBy}
					onValueChange={(value) => {
						if (isSortField(value)) onSortBy(value);
					}}
				>
					<DropdownMenuRadioItem value="name">
						{t("storageBrowser.sortName", "Name")}
					</DropdownMenuRadioItem>
					<DropdownMenuRadioItem value="date">
						{t("storageBrowser.sortDate", "Date modified")}
					</DropdownMenuRadioItem>
					<DropdownMenuRadioItem value="size">
						{t("storageBrowser.sortSize", "Size")}
					</DropdownMenuRadioItem>
					<DropdownMenuRadioItem value="type">
						{t("storageBrowser.sortType", "Type")}
					</DropdownMenuRadioItem>
				</DropdownMenuRadioGroup>
				<DropdownMenuSeparator />
				<DropdownMenuRadioGroup
					value={sortOrder}
					onValueChange={(value) =>
						onSortOrder(value === "desc" ? "desc" : "asc")
					}
				>
					<DropdownMenuRadioItem value="asc">
						{t("storageBrowser.ascending", "Ascending")}
					</DropdownMenuRadioItem>
					<DropdownMenuRadioItem value="desc">
						{t("storageBrowser.descending", "Descending")}
					</DropdownMenuRadioItem>
				</DropdownMenuRadioGroup>
				<DropdownMenuSeparator />
				<DropdownMenuRadioGroup
					value={viewMode}
					onValueChange={(value) =>
						onViewMode(value === "grid" ? "grid" : "list")
					}
				>
					<DropdownMenuRadioItem value="list">
						<ListIcon className="size-4" aria-hidden />
						{t("storageBrowser.viewList", "List")}
					</DropdownMenuRadioItem>
					<DropdownMenuRadioItem value="grid">
						<LayoutGridIcon className="size-4" aria-hidden />
						{t("storageBrowser.viewGrid", "Grid")}
					</DropdownMenuRadioItem>
				</DropdownMenuRadioGroup>
				<DropdownMenuSeparator />
				<DropdownMenuItem disabled={refreshing} onSelect={onRefresh}>
					<RefreshCwIcon
						className={cn("size-4", refreshing && "animate-spin")}
						aria-hidden
					/>
					{t("storageBrowser.refresh", "Refresh")}
				</DropdownMenuItem>
				{menuItems && (
					<>
						<DropdownMenuSeparator />
						{menuItems}
					</>
				)}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

/** Search, one Add menu and the ⋯ menu: everything the old row of icon buttons did. */
export function StorageToolbar({
	title,
	search,
	onSearch,
	showSearch,
	add,
	sortBy,
	sortOrder,
	viewMode,
	refreshing,
	onSortBy,
	onSortOrder,
	onViewMode,
	onRefresh,
	menuItems,
}: Readonly<{
	title?: string;
	search: string;
	onSearch: (value: string) => void;
	showSearch: boolean;
	add: StorageAddActions;
	sortBy: StorageSortField;
	sortOrder: StorageSortOrder;
	viewMode: StorageViewMode;
	refreshing?: boolean;
	onSortBy: (field: StorageSortField) => void;
	onSortOrder: (order: StorageSortOrder) => void;
	onViewMode: (mode: StorageViewMode) => void;
	onRefresh: () => void;
	menuItems?: ReactNode;
}>) {
	const { t } = useTranslation("common");
	const searchLabel = t("storageBrowser.search", "Search files");
	return (
		<div className="flex shrink-0 flex-col gap-2 px-4 pt-3 pb-2">
			{title && (
				<h2 className="min-w-0 truncate text-lg font-semibold">{title}</h2>
			)}
			<div className="flex items-center gap-2">
				{showSearch ? (
					<div className="relative min-w-0 flex-1">
						<SearchIcon
							className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground"
							aria-hidden
						/>
						<Input
							type="search"
							aria-label={searchLabel}
							placeholder={searchLabel}
							className="h-9 rounded-full pl-9"
							value={search}
							onChange={(event) => onSearch(event.target.value)}
						/>
					</div>
				) : (
					<span className="flex-1" />
				)}
				<AddMenu actions={add} />
				<MoreMenu
					sortBy={sortBy}
					sortOrder={sortOrder}
					viewMode={viewMode}
					refreshing={refreshing}
					onSortBy={onSortBy}
					onSortOrder={onSortOrder}
					onViewMode={onViewMode}
					onRefresh={onRefresh}
					menuItems={menuItems}
				/>
			</div>
		</div>
	);
}

/** An empty folder: one way in that stands out, the other two beside it. */
export function StorageEmptyState({
	inFolder,
	add,
}: Readonly<{ inFolder: boolean; add: StorageAddActions }>) {
	const { t } = useTranslation("common");
	return (
		<div className="flex flex-1 flex-col items-center justify-center gap-3 px-6 py-12 text-center">
			<span className="grid size-12 place-items-center rounded-2xl bg-muted text-muted-foreground">
				<FolderOpenIcon className="size-6" aria-hidden />
			</span>
			<div className="flex flex-col gap-1">
				<p className="text-[0.9375rem] font-medium">
					{inFolder
						? t("storageBrowser.emptyFolder", "This folder is empty")
						: t("storageBrowser.emptyTitle", "No files yet")}
				</p>
				<p className="max-w-72 text-sm text-muted-foreground">
					{t(
						"storageBrowser.emptyHint",
						"Add files or drop them here to keep them in one place.",
					)}
				</p>
			</div>
			<Button className="mt-1 gap-1.5 rounded-full" onClick={add.onUploadFiles}>
				<UploadIcon className="size-4" aria-hidden />
				{t("storageBrowser.addFiles", "Add files")}
			</Button>
			<div className="flex flex-wrap justify-center gap-1">
				<Button variant="ghost" size="sm" onClick={add.onUploadFolder}>
					{t("storageBrowser.uploadFolder", "Upload folder")}
				</Button>
				<Button variant="ghost" size="sm" onClick={add.onNewFolder}>
					{t("storageBrowser.newFolder", "New folder")}
				</Button>
			</div>
		</div>
	);
}

/** Shown over the list while files are dragged onto it. */
export function StorageDropHint({ target }: Readonly<{ target: string }>) {
	const { t } = useTranslation("common");
	return (
		<div
			aria-hidden
			className="pointer-events-none absolute inset-2 z-40 flex flex-col items-center justify-center gap-2 rounded-xl border-2 border-dashed border-primary bg-background/90 text-center"
		>
			<UploadIcon className="size-7 text-primary" aria-hidden />
			<p className="px-6 text-[0.9375rem] font-medium">
				{t("storageBrowser.dropHint", "Drop files to add them to {{target}}", {
					target,
				})}
			</p>
		</div>
	);
}
