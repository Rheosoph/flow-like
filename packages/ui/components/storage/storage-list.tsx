"use client";

import { useTranslation } from "@flow-like/locales";
import { type ReactNode, useMemo } from "react";
import type { IStorageItem } from "../../lib/schema/storage/storage-item";
import { ListGroup } from "../ui/grouped-list";

export type StorageItemVariant = "row" | "tile";

/** "Recent" earns its place only once the files no longer fit on one screen. */
const RECENT_AFTER = 6;
const RECENT_COUNT = 3;

const GROUP_TITLE =
	"px-1 text-[0.8125rem] font-semibold text-muted-foreground truncate";

function modifiedAt(item: IStorageItem) {
	const time = new Date(item.last_modified ?? 0).getTime();
	return Number.isNaN(time) ? 0 : time;
}

function Count({ value }: Readonly<{ value: number }>) {
	return (
		<span className="text-xs text-muted-foreground tabular-nums">
			{value.toLocaleString()}
		</span>
	);
}

interface Group {
	key: string;
	title: string;
	items: readonly IStorageItem[];
	count?: number;
}

/**
 * A folder holds tens of thousands of entries at most, so every row and tile opts
 * into `content-visibility` and the browser skips layout and paint for those
 * off-screen. JS windowing was tried here and could not repaint reliably: the
 * re-renders the virtualizer schedules on itself never land in this page's tree.
 */
export function StorageListing({
	items,
	showRecent,
	viewMode,
	query,
	renderItem,
}: Readonly<{
	/** Already sorted and filtered. */
	items: readonly IStorageItem[];
	/** Only at the top level and without a search. */
	showRecent: boolean;
	viewMode: "list" | "grid";
	query: string;
	renderItem: (item: IStorageItem, variant: StorageItemVariant) => ReactNode;
}>) {
	const { t } = useTranslation("common");
	const groups = useMemo<Group[]>(() => {
		const folders = items.filter((item) => item.is_dir);
		const files = items.filter((item) => !item.is_dir);
		const recent =
			showRecent && files.length > RECENT_AFTER
				? [...files]
						.sort((a, b) => modifiedAt(b) - modifiedAt(a))
						.slice(0, RECENT_COUNT)
				: [];
		return [
			{
				key: "recent",
				title: t("storageBrowser.recent", "Recent"),
				items: recent,
			},
			{
				key: "folders",
				title: t("storageBrowser.folders", "Folders"),
				items: folders,
				count: folders.length,
			},
			{
				key: "files",
				title: t("storageBrowser.filesGroup", "Files"),
				items: files,
				count: files.length,
			},
		].filter((group) => group.items.length > 0);
	}, [items, showRecent, t]);

	if (groups.length === 0) {
		return query ? (
			<p className="px-1 py-10 text-center text-sm text-muted-foreground">
				{t("storageBrowser.noMatches", "Nothing matches “{{query}}”", {
					query,
				})}
			</p>
		) : null;
	}

	if (viewMode === "grid") {
		return (
			<div className="flex flex-col gap-5">
				{groups.map((group) => (
					<section key={group.key} className="flex flex-col gap-2">
						<div className="flex min-h-6 items-center justify-between gap-2 pr-1">
							<h3 className={GROUP_TITLE}>{group.title}</h3>
							{group.count !== undefined && <Count value={group.count} />}
						</div>
						<div className="grid grid-cols-2 gap-2 @md/storage:grid-cols-3 @2xl/storage:grid-cols-4 @5xl/storage:grid-cols-6">
							{group.items.map((item) => (
								<div
									key={item.location}
									className="min-w-0 [content-visibility:auto] [contain-intrinsic-size:auto_176px]"
								>
									{renderItem(item, "tile")}
								</div>
							))}
						</div>
					</section>
				))}
			</div>
		);
	}

	return (
		<div className="flex flex-col gap-5">
			{groups.map((group) => (
				<ListGroup
					key={group.key}
					title={group.title}
					action={
						group.count !== undefined ? (
							<Count value={group.count} />
						) : undefined
					}
				>
					{group.items.map((item) => (
						<div
							key={item.location}
							className="min-w-0 [content-visibility:auto] [contain-intrinsic-size:auto_52px]"
						>
							{renderItem(item, "row")}
						</div>
					))}
				</ListGroup>
			))}
		</div>
	);
}
