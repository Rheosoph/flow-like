"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ChevronDownIcon,
	ChevronLeftIcon,
	FolderIcon,
	HardDriveIcon,
} from "lucide-react";
import { decodeStorageSegment } from "../../lib/storage-tree";
import { Button } from "../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";

/**
 * Inside a folder: "‹ parent" goes up one level, and the folder's name opens the
 * path above it. At the root it shows nothing.
 */
export function StorageFolderBar({
	prefix,
	rootLabel,
	onNavigate,
}: Readonly<{
	prefix: string;
	rootLabel: string;
	onNavigate: (prefix: string) => void;
}>) {
	const { t } = useTranslation("common");
	const segments = prefix.split("/").filter((segment) => segment !== "");
	if (segments.length === 0) return null;

	const current = decodeStorageSegment(segments[segments.length - 1]);
	const ancestors = segments.slice(0, -1).map((segment, index) => ({
		prefix: segments.slice(0, index + 1).join("/"),
		label: decodeStorageSegment(segment),
	}));
	const parent = ancestors[ancestors.length - 1];

	return (
		<div className="flex shrink-0 flex-col gap-0.5 px-2 pb-1">
			<Button
				variant="ghost"
				size="sm"
				className="h-8 max-w-full justify-start gap-0.5 self-start px-1.5 text-primary hover:text-primary"
				onClick={() => onNavigate(parent?.prefix ?? "")}
			>
				<ChevronLeftIcon className="size-4 shrink-0" aria-hidden />
				<span className="truncate">{parent?.label ?? rootLabel}</span>
			</Button>
			<DropdownMenu>
				<DropdownMenuTrigger asChild>
					<button
						type="button"
						aria-label={t("storageBrowser.folderPath", "Folder path")}
						className="flex max-w-full items-center gap-1 self-start rounded-md px-2 text-left text-lg font-semibold hover:bg-muted/60 focus-visible:bg-muted/60 focus-visible:outline-none"
					>
						<span className="truncate">{current}</span>
						<ChevronDownIcon
							className="size-4 shrink-0 text-muted-foreground"
							aria-hidden
						/>
					</button>
				</DropdownMenuTrigger>
				<DropdownMenuContent align="start" className="max-w-72 min-w-52">
					<DropdownMenuItem onSelect={() => onNavigate("")}>
						<HardDriveIcon className="size-4" aria-hidden />
						<span className="truncate">{rootLabel}</span>
					</DropdownMenuItem>
					{ancestors.map((ancestor, index) => (
						<DropdownMenuItem
							key={ancestor.prefix}
							onSelect={() => onNavigate(ancestor.prefix)}
							style={{ paddingLeft: `${0.5 + (index + 1) * 0.75}rem` }}
						>
							<FolderIcon className="size-4" aria-hidden />
							<span className="truncate">{ancestor.label}</span>
						</DropdownMenuItem>
					))}
					<DropdownMenuItem
						disabled
						style={{
							paddingLeft: `${0.5 + (ancestors.length + 1) * 0.75}rem`,
						}}
					>
						<FolderIcon className="size-4" aria-hidden />
						<span className="truncate font-medium">{current}</span>
					</DropdownMenuItem>
				</DropdownMenuContent>
			</DropdownMenu>
		</div>
	);
}
