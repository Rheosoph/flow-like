"use client";

import {
	FileArchiveIcon,
	FileAudioIcon,
	FileCodeIcon,
	FileIcon,
	FileImageIcon,
	FileSpreadsheetIcon,
	FileTextIcon,
	FileVideoIcon,
	FolderIcon,
	LockIcon,
	type LucideIcon,
	PresentationIcon,
} from "lucide-react";
import { cn, humanFileSize } from "../../lib/utils";

export type StorageKind =
	| "folder"
	| "locked"
	| "document"
	| "pdf"
	| "sheet"
	| "slides"
	| "image"
	| "video"
	| "audio"
	| "code"
	| "archive"
	| "file";

const EXTENSION_GROUPS: ReadonlyArray<[StorageKind, string]> = [
	["pdf", "pdf"],
	["document", "doc docx odt rtf pages md mdx txt log"],
	["sheet", "csv tsv xls xlsx ods numbers parquet"],
	["slides", "ppt pptx odp key"],
	[
		"image",
		"png apng jpg jpeg jpe jfif gif bmp webp svg heic heif avif tif tiff",
	],
	["video", "mp4 m4v mkv webm ogv avi mov"],
	["audio", "mp3 wav wave ogg oga opus flac aac m4a aif aiff"],
	[
		"code",
		"json xml css js jsx ts tsx py java c cpp h hpp cs go rb php swift kt rs html yml yaml toml sql sh bash scss sass less vue svelte ini conf cfg env db sqlite",
	],
	["archive", "zip rar 7z tar gz tgz bz2 xz"],
];

const EXTENSION_KINDS: ReadonlyMap<string, StorageKind> = new Map(
	EXTENSION_GROUPS.flatMap(([kind, extensions]) =>
		extensions.split(" ").map((extension) => [extension, kind] as const),
	),
);

export function storageKind(name: string, isDir = false): StorageKind {
	if (isDir) return "folder";
	const extension = name.includes(".")
		? (name.split(".").pop()?.toLowerCase() ?? "")
		: "";
	return EXTENSION_KINDS.get(extension) ?? "file";
}

/** Each kind's tint comes from the chart palette, which has a light and a dark step per hue. */
const KIND_LOOK: Readonly<
	Record<StorageKind, { icon: LucideIcon; tint: string }>
> = {
	folder: { icon: FolderIcon, tint: "bg-primary/12 text-primary" },
	locked: { icon: LockIcon, tint: "bg-muted text-muted-foreground" },
	document: {
		icon: FileTextIcon,
		tint: "bg-[color-mix(in_oklch,var(--fl-chat-chart-5)_16%,transparent)] text-(--fl-chat-chart-5)",
	},
	pdf: {
		icon: FileTextIcon,
		tint: "bg-[color-mix(in_oklch,var(--fl-chat-chart-7)_16%,transparent)] text-(--fl-chat-chart-7)",
	},
	sheet: {
		icon: FileSpreadsheetIcon,
		tint: "bg-[color-mix(in_oklch,var(--fl-chat-chart-6)_16%,transparent)] text-(--fl-chat-chart-6)",
	},
	slides: {
		icon: PresentationIcon,
		tint: "bg-[color-mix(in_oklch,var(--fl-chat-chart-1)_16%,transparent)] text-(--fl-chat-chart-1)",
	},
	image: {
		icon: FileImageIcon,
		tint: "bg-[color-mix(in_oklch,var(--fl-chat-chart-4)_18%,transparent)] text-(--fl-chat-chart-4)",
	},
	video: {
		icon: FileVideoIcon,
		tint: "bg-[color-mix(in_oklch,var(--fl-chat-chart-2)_16%,transparent)] text-(--fl-chat-chart-2)",
	},
	audio: {
		icon: FileAudioIcon,
		tint: "bg-[color-mix(in_oklch,var(--fl-chat-chart-3)_16%,transparent)] text-(--fl-chat-chart-3)",
	},
	code: {
		icon: FileCodeIcon,
		tint: "bg-[color-mix(in_oklch,var(--fl-chat-chart-8)_18%,transparent)] text-(--fl-chat-chart-8)",
	},
	archive: { icon: FileArchiveIcon, tint: "bg-muted text-muted-foreground" },
	file: { icon: FileIcon, tint: "bg-muted text-muted-foreground" },
};

/** The tinted square at the start of a storage row, or the large one on a tile. */
export function StorageKindTile({
	kind,
	size = "row",
	className,
}: Readonly<{
	kind: StorageKind;
	size?: "row" | "tile";
	className?: string;
}>) {
	const { icon: Icon, tint } = KIND_LOOK[kind];
	return (
		<span
			aria-hidden
			className={cn(
				"grid shrink-0 place-items-center",
				size === "row" ? "size-8 rounded-lg" : "aspect-4/3 w-full rounded-lg",
				tint,
				className,
			)}
		>
			<Icon className={size === "row" ? "size-4" : "size-8"} />
		</span>
	);
}

/** "Today 14:02", "9 Dec" or "9 Dec 2025" in the reader's language. */
export function storageDateLabel(
	value: string | number | Date | undefined | null,
	language?: string,
	now: Date = new Date(),
): string {
	if (value === undefined || value === null || value === "") return "";
	const date = new Date(value);
	if (Number.isNaN(date.getTime())) return "";
	if (date.toDateString() === now.toDateString()) {
		return date.toLocaleTimeString(language, {
			hour: "2-digit",
			minute: "2-digit",
		});
	}
	return date.toLocaleDateString(language, {
		day: "numeric",
		month: "short",
		year: date.getFullYear() === now.getFullYear() ? undefined : "numeric",
	});
}

/** A file's second line: its size and when it last changed. */
export function storageFileHint(
	size: number | undefined,
	modified: string | number | Date | undefined | null,
	language?: string,
): string {
	return [
		typeof size === "number" ? humanFileSize(size, true) : "",
		storageDateLabel(modified, language),
	]
		.filter(Boolean)
		.join(" · ");
}
