"use client";

import { useTranslation } from "@flow-like/locales";
import {
	CalendarClockIcon,
	ChevronDownIcon,
	ChevronRightIcon,
	DownloadIcon,
	EllipsisIcon,
	GavelIcon,
	HistoryIcon,
	UploadIcon,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import { cn, humanFileSize } from "../../lib/utils";
import type { ILockedItem } from "../../state/backend-state/locked-storage-state";
import {
	Badge,
	Button,
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "../ui";
import { retentionLabel } from "./locked-storage-entries";
import { StorageKindTile } from "./storage-kind";

const BADGE_CLASS = "h-4 shrink-0 px-1 py-0 text-[0.6875rem]";

export interface ILockedFileRowActions {
	onOpen: (item: ILockedItem) => void;
	onDownload: (item: ILockedItem) => void;
	onShowVersions: (item: ILockedItem) => void;
	onUploadVersion?: (item: ILockedItem) => void;
	onExtendRetention?: (item: ILockedItem) => void;
	onToggleLegalHold?: (item: ILockedItem) => void;
	/** Renders the version list shown when the row is expanded. */
	renderVersions?: (item: ILockedItem) => ReactNode;
}

export function LockedFileRow({
	item,
	highlight,
	actions,
}: Readonly<{
	item: ILockedItem;
	highlight: boolean;
	actions: ILockedFileRowActions;
}>) {
	const { t, i18n } = useTranslation("common");
	const language = i18n.resolvedLanguage ?? i18n.language;
	const [expanded, setExpanded] = useState(false);
	const latest = item.latest;
	const legalHold = !!latest?.legal_hold;
	const lockedVersion = latest?.status === "locked" ? latest : null;
	const ToggleIcon = expanded ? ChevronDownIcon : ChevronRightIcon;

	return (
		<div
			className={cn("group relative w-full min-w-0", highlight && "bg-muted")}
			data-locked-item={item.id}
		>
			<div className="flex min-h-13 w-full min-w-0 items-center gap-1 pr-2">
				<button
					type="button"
					aria-current={highlight ? "page" : undefined}
					className="flex min-w-0 flex-1 items-center gap-3 self-stretch py-2.5 pl-3.5 text-left transition-colors hover:bg-muted/50 focus-visible:bg-muted/50 focus-visible:outline-none"
					onClick={() => actions.onOpen(item)}
				>
					<StorageKindTile kind="locked" />
					<span className="flex min-w-0 flex-1 flex-col">
						<span className="truncate text-[0.9375rem] leading-snug">
							{item.name}
						</span>
						<span className="mt-0.5 flex min-w-0 items-center gap-1.5 text-[0.8125rem] leading-snug text-muted-foreground">
							<Badge variant="secondary" className={BADGE_CLASS}>
								{t("lockedStorage.versionBadge", "v{{version}}", {
									version: latest?.version ?? item.latest_version,
								})}
							</Badge>
							<span className="truncate">
								{[
									humanFileSize(item.live_size, true),
									latest ? retentionLabel(latest, language, t) : "",
								]
									.filter(Boolean)
									.join(" · ")}
							</span>
							{legalHold && (
								<Badge variant="destructive" className={BADGE_CLASS}>
									<GavelIcon className="mr-1 h-3 w-3" />
									{t("lockedStorage.legalHold", "Legal hold")}
								</Badge>
							)}
						</span>
					</span>
				</button>
				{actions.renderVersions && (
					<Button
						type="button"
						variant="ghost"
						size="sm"
						className="shrink-0 gap-1 px-2 text-xs text-muted-foreground"
						aria-expanded={expanded}
						aria-label={
							expanded
								? t("lockedStorage.hideVersions", "Hide versions")
								: t("lockedStorage.showVersions", "Show versions")
						}
						onClick={() => setExpanded((open) => !open)}
					>
						<HistoryIcon className="h-3.5 w-3.5" />
						{item.live_versions}
						<ToggleIcon className="h-3.5 w-3.5" />
					</Button>
				)}
				<DropdownMenu>
					<DropdownMenuTrigger asChild>
						<Button
							type="button"
							aria-label={t(
								"lockedStorage.actionsFor",
								"Locked file actions for {{name}}",
								{ name: item.name },
							)}
							className="size-8 shrink-0 rounded-full opacity-0 transition-opacity @max-xl/storage:opacity-100 pointer-coarse:opacity-100 group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100"
							variant="ghost"
							size="icon"
							onClick={(event) => {
								event.stopPropagation();
								event.preventDefault();
							}}
						>
							<EllipsisIcon className="size-4" />
						</Button>
					</DropdownMenuTrigger>
					<DropdownMenuContent align="end">
						<DropdownMenuLabel>
							{t("lockedStorage.lockedFile", "Locked file")}
						</DropdownMenuLabel>
						<DropdownMenuSeparator />
						<DropdownMenuItem onSelect={() => actions.onDownload(item)}>
							<DownloadIcon className="h-4 w-4 mr-2" />
							{t("lockedStorage.downloadLatest", "Download latest")}
						</DropdownMenuItem>
						<DropdownMenuItem onSelect={() => actions.onShowVersions(item)}>
							<HistoryIcon className="h-4 w-4 mr-2" />
							{t("lockedStorage.viewVersions", "View versions")}
						</DropdownMenuItem>
						{actions.onUploadVersion && (
							<DropdownMenuItem
								onSelect={() => actions.onUploadVersion?.(item)}
							>
								<UploadIcon className="h-4 w-4 mr-2" />
								{t("lockedStorage.uploadNewVersion", "Upload new version")}
							</DropdownMenuItem>
						)}
						{lockedVersion &&
							(actions.onExtendRetention || actions.onToggleLegalHold) && (
								<DropdownMenuSeparator />
							)}
						{lockedVersion &&
							actions.onExtendRetention &&
							lockedVersion.enforcement === "object" && (
								<DropdownMenuItem
									onSelect={() => actions.onExtendRetention?.(item)}
								>
									<CalendarClockIcon className="h-4 w-4 mr-2" />
									{t("lockedStorage.extendRetention", "Extend retention")}
								</DropdownMenuItem>
							)}
						{lockedVersion && actions.onToggleLegalHold && (
							<DropdownMenuItem
								onSelect={() => actions.onToggleLegalHold?.(item)}
							>
								<GavelIcon className="h-4 w-4 mr-2" />
								{legalHold
									? t("lockedStorage.releaseLegalHold", "Release legal hold")
									: t("lockedStorage.placeLegalHold", "Place legal hold")}
							</DropdownMenuItem>
						)}
					</DropdownMenuContent>
				</DropdownMenu>
			</div>
			{expanded && actions.renderVersions?.(item)}
		</div>
	);
}
