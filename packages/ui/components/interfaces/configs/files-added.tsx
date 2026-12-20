"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery } from "@tanstack/react-query";
import { ChevronRight, Folder, Loader2 } from "lucide-react";
import { useState } from "react";
import { asArray } from "../../../lib/response-shape";
import type { IStorageItem } from "../../../lib/schema/storage/storage-item";
import {
	type IStorageTreeEntry,
	normalizePrefix,
	sortStorageEntries,
	storageDisplayName,
	storageDisplayPath,
	storagePrefixTrail,
	storageTreeEntry,
} from "../../../lib/storage-tree";
import { useBackend, useBackendReady } from "../../../state/backend-state";
import { Button, Label, Switch } from "../../ui";
import type { IConfigInterfaceProps } from "../interfaces";

/** The folders directly inside `prefix`, sorted by name. */
export function subfolderEntries(
	items: readonly IStorageItem[] | null | undefined,
	prefix: string,
): readonly IStorageTreeEntry[] {
	return sortStorageEntries(
		asArray(items)
			.map((item) => storageTreeEntry(item, prefix, "app"))
			.filter((entry) => entry.isFolder && entry.name),
	);
}

export function watchedFolder(config: IConfigInterfaceProps["config"]): string {
	return typeof config?.folder === "string"
		? normalizePrefix(config.folder)
		: "";
}

export function FilesAddedConfig({
	appId,
	config,
	isEditing,
	onConfigUpdate,
}: IConfigInterfaceProps) {
	const { t } = useTranslation("interfaces");
	const backend = useBackend();
	const backendReady = useBackendReady();
	const folder = watchedFolder(config);
	const subfolders = config?.subfolders === true;
	const [prefix, setPrefix] = useState(folder);
	const listing = useQuery({
		queryKey: ["files-added-folder-picker", appId, prefix],
		queryFn: () => backend.storageState.listStorageItems(appId, prefix),
		enabled: backendReady && appId.length > 0,
		staleTime: 30_000,
		retry: false,
	});
	const entries = subfolderEntries(listing.data, prefix);
	const rootName = t("filesAddedRoot", "App storage");

	const save = (nextFolder: string, nextSubfolders: boolean) =>
		onConfigUpdate({
			...config,
			sink_type: "files_added",
			folder: nextFolder,
			subfolders: nextSubfolders,
		});

	return (
		<div className="w-full space-y-3">
			<div className="space-y-1">
				<Label>{t("filesAddedFolder", "Watched folder")}</Label>
				<p className="truncate text-sm font-medium" title={folder || rootName}>
					{folder ? storageDisplayPath(folder) : rootName}
				</p>
			</div>
			<nav
				aria-label={t("filesAddedBrowse", "Browse folders")}
				className="flex flex-wrap items-center gap-1"
			>
				{storagePrefixTrail(prefix).map((step, index) => (
					<div key={step} className="flex min-w-0 items-center gap-1">
						{index > 0 && (
							<ChevronRight
								aria-hidden="true"
								className="size-3 text-muted-foreground"
							/>
						)}
						<Button
							type="button"
							variant="ghost"
							size="sm"
							className="h-7 max-w-full px-2 text-xs"
							disabled={step === prefix}
							aria-current={step === prefix ? "page" : undefined}
							onClick={() => setPrefix(step)}
						>
							<span className="truncate">
								{step ? storageDisplayName(step) : rootName}
							</span>
						</Button>
					</div>
				))}
			</nav>
			<div className="max-h-56 overflow-y-auto rounded-lg border border-border/60 p-1">
				{!backendReady || listing.isPending ? (
					<output className="flex items-center gap-2 px-2 py-3 text-xs text-muted-foreground">
						<Loader2 aria-hidden="true" className="size-4 animate-spin" />
						{t("filesAddedLoading", "Loading folders…")}
					</output>
				) : listing.isError ? (
					<p role="alert" className="px-2 py-3 text-xs text-destructive">
						{t(
							"filesAddedListFailed",
							"The folders of this app could not be loaded.",
						)}
					</p>
				) : entries.length === 0 ? (
					<output className="block px-2 py-3 text-xs text-muted-foreground">
						{t("filesAddedNoFolders", "No folders in here.")}
					</output>
				) : (
					<ul className="space-y-0.5">
						{entries.map((entry) => (
							<li key={entry.path}>
								<Button
									type="button"
									variant="ghost"
									size="sm"
									className="w-full justify-start text-xs"
									title={storageDisplayPath(entry.path)}
									onClick={() => setPrefix(entry.path)}
								>
									<Folder aria-hidden="true" className="size-4" />
									<span className="truncate">{entry.name}</span>
									<ChevronRight aria-hidden="true" className="ml-auto size-3" />
								</Button>
							</li>
						))}
					</ul>
				)}
			</div>
			<Button
				type="button"
				variant="outline"
				size="sm"
				disabled={!isEditing || prefix === folder}
				onClick={() => save(prefix, subfolders)}
			>
				{t("filesAddedWatch", "Watch this folder")}
			</Button>
			<div className="flex items-center justify-between gap-3">
				<Label htmlFor="files_added_subfolders">
					{t("filesAddedSubfolders", "Include subfolders")}
				</Label>
				<Switch
					id="files_added_subfolders"
					checked={subfolders}
					disabled={!isEditing}
					onCheckedChange={(checked) => save(folder, checked)}
				/>
			</div>
			<p className="text-sm text-muted-foreground">
				{t(
					"filesAddedHint",
					"New or replaced files in this folder start this event on the server, with the files listed. Files added during a run start one follow-up run when it ends. Files that a run of this event writes into the folder start it again, so write results somewhere else.",
				)}
			</p>
		</div>
	);
}
