"use client";

import { useTranslation } from "@flow-like/locales";
import { Clock, History } from "lucide-react";
import { useRef } from "react";
import { useAppCategoryLabel } from "../../lib/app-category";
import { categoryColor } from "../../lib/category-meta";
import { AppCard } from "../ui/app-card";
import { AppTypeMark } from "../ui/app-type-mark";
import { RelativeTime } from "../ui/relative-time";
import type { LibraryItem } from "./library-types";
import { lastTouched } from "./library-types";
import { useGridColumns } from "./use-grid-columns";

const JUMP_BACK_IN_CARD_MIN_W = 260;

const SHELF_TITLE_CLASS =
	"text-xs font-medium uppercase tracking-widest text-muted-foreground/60";

interface ShelfProps {
	items: LibraryItem[];
	onAppClick: (id: string) => void;
	settingsHref?: (id: string) => string;
	appHref?: (id: string) => string;
}

function ShelfCard({
	item,
	onAppClick,
	settingsHref,
	appHref,
}: Readonly<Omit<ShelfProps, "items"> & { item: LibraryItem }>) {
	return (
		<AppCard
			isOwned
			app={item.app}
			metadata={item}
			variant="small"
			onClick={() => onAppClick(item.id)}
			settingsHref={settingsHref?.(item.id)}
			href={appHref?.(item.id)}
			className="w-full"
		/>
	);
}

/** Mounted only with items, so the column count is measured on a real grid. */
function SingleRowGrid({ items, ...cardProps }: Readonly<ShelfProps>) {
	const containerRef = useRef<HTMLDivElement>(null);
	const cols = useGridColumns(containerRef, JUMP_BACK_IN_CARD_MIN_W);
	return (
		<div
			ref={containerRef}
			className="grid gap-3"
			style={{
				gridTemplateColumns: `repeat(auto-fill, minmax(${JUMP_BACK_IN_CARD_MIN_W}px, 1fr))`,
			}}
		>
			{items.slice(0, cols).map((item) => (
				<ShelfCard key={item.id} item={item} {...cardProps} />
			))}
		</div>
	);
}

export function JumpBackInShelf({
	items,
	isMobile = false,
	...cardProps
}: Readonly<ShelfProps & { isMobile?: boolean }>) {
	const { t } = useTranslation("common");

	if (items.length === 0) return null;

	return (
		<section>
			<div className="flex items-center gap-2 mb-2 md:mb-3">
				<History className="h-3.5 w-3.5 text-primary/70" />
				<h2
					className={
						isMobile
							? "text-base font-bold tracking-tight text-foreground"
							: SHELF_TITLE_CLASS
					}
				>
					{t("jumpBackIn", "Jump back in")}
				</h2>
			</div>

			{isMobile ? (
				<div className="-mx-4 flex snap-x snap-mandatory scroll-px-4 gap-3 overflow-x-auto px-4 pb-1">
					{items.map((item) => (
						<div key={item.id} className="w-[80%] shrink-0 snap-start">
							<ShelfCard item={item} {...cardProps} />
						</div>
					))}
				</div>
			) : (
				<SingleRowGrid items={items} {...cardProps} />
			)}
		</section>
	);
}

export function RecentlyUpdatedRail({
	items,
	onAppClick,
	appHref,
}: Readonly<Omit<ShelfProps, "settingsHref">>) {
	const { t } = useTranslation("common");

	if (items.length === 0) return null;

	return (
		<section className="rounded-2xl border border-border/40 bg-muted/20 p-4">
			<div className="flex items-center gap-2 mb-3">
				<Clock className="h-3.5 w-3.5 text-muted-foreground/50" />
				<h2 className={SHELF_TITLE_CLASS}>
					{t("recentlyUpdated", "Recently updated")}
				</h2>
			</div>
			<ul className="space-y-0.5">
				{items.map((item) => (
					<li key={item.id}>
						<UpdatedRow
							item={item}
							onClick={() => onAppClick(item.id)}
							href={appHref?.(item.id)}
						/>
					</li>
				))}
			</ul>
		</section>
	);
}

function UpdatedRow({
	item,
	onClick,
	href,
}: Readonly<{ item: LibraryItem; onClick: () => void; href?: string }>) {
	const categoryLabel = useAppCategoryLabel();
	const name = item.name ?? item.id;

	return (
		<button
			type="button"
			onClick={onClick}
			data-href={href}
			data-title={name}
			className="group flex w-full items-center gap-3 rounded-xl px-2 py-2 text-left transition-colors hover:bg-muted/50 focus-visible:bg-muted/50 focus-visible:outline-none"
		>
			<AppTypeMark
				type={item.app.app_type}
				size={32}
				src={item.icon ?? "/app-logo.webp"}
				fallback={name.substring(0, 2).toUpperCase()}
			/>
			<span className="min-w-0 flex-1">
				<span className="block truncate text-sm font-medium text-foreground/90 group-hover:text-foreground">
					{name}
				</span>
				<span className="flex items-center gap-1.5 text-xs text-muted-foreground/70">
					<span
						className="h-1.5 w-1.5 shrink-0 rounded-full"
						style={{
							backgroundColor: categoryColor(item.app.primary_category),
						}}
					/>
					<span className="truncate">
						{categoryLabel(item.app.primary_category)}
					</span>
					<span aria-hidden="true">·</span>
					<RelativeTime
						value={lastTouched(item)}
						style="short"
						className="shrink-0"
					/>
				</span>
			</span>
		</button>
	);
}
