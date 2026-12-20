"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowDownAZ, Clock, Eye, EyeOff, Plus, Search, X } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "../../lib/utils";
import { Button } from "../ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "../ui/tooltip";
import { JoinInline } from "./library-sub-components";
import type { SortMode } from "./library-types";

export interface FilterChip {
	id: string;
	label: string;
	count: number;
}

export function LibraryToolbar({
	query,
	onQueryChange,
	visibilityMode,
	onVisibilityModeChange,
	onCreate,
	extraActions,
	compact,
}: Readonly<{
	query: string;
	onQueryChange: (query: string) => void;
	visibilityMode: boolean;
	onVisibilityModeChange: (on: boolean) => void;
	onCreate: () => void;
	extraActions?: ReactNode;
	compact: boolean;
}>) {
	const { t } = useTranslation("common");
	const toggleHint = t(
		"clickAnyAppToToggleItInYourLibraryFadedAppsAreHidden",
		"Click any app to toggle it in your library. Faded apps are hidden.",
	);
	return (
		<div className={cn("space-y-2 pb-3", compact ? "px-4 pt-1" : "px-8 pt-5")}>
			<div className="flex flex-wrap items-center gap-2">
				<SearchField value={query} onChange={onQueryChange} />
				{!compact && (
					<>
						<JoinInline />
						{extraActions}
					</>
				)}
				{(!compact || visibilityMode) && (
					<VisibilityToggle
						active={visibilityMode}
						onToggle={() => onVisibilityModeChange(!visibilityMode)}
					/>
				)}
				{!compact && (
					<Button
						onClick={onCreate}
						data-guide="library-new-app"
						aria-label={t("newApp", "New app")}
						className="h-10 gap-1.5 rounded-full bg-foreground pr-4 pl-3 text-[13px] font-semibold text-background hover:bg-foreground/90"
					>
						<Plus className="h-4 w-4" />
						{t("newApp", "New app")}
					</Button>
				)}
				{!compact && (
					<p className="ml-auto hidden text-xs text-muted-foreground xl:block">
						{visibilityMode
							? toggleHint
							: t(
									"libraryClickHint",
									"Click opens the app · right-click or press and hold for quick settings",
								)}
					</p>
				)}
			</div>
			{visibilityMode && (
				<p className="text-xs text-muted-foreground xl:hidden">{toggleHint}</p>
			)}
		</div>
	);
}

function SearchField({
	value,
	onChange,
}: Readonly<{ value: string; onChange: (value: string) => void }>) {
	const { t } = useTranslation("common");
	return (
		<label className="relative block min-w-0 flex-[1_1_240px] sm:max-w-[520px]">
			<span className="sr-only">{t("librarySearchApps", "Search apps")}</span>
			<Search className="pointer-events-none absolute left-[15px] top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
			<input
				type="search"
				value={value}
				onChange={(event) => onChange(event.target.value)}
				placeholder={t(
					"librarySearchPlaceholder",
					"Search apps, suites, tags…",
				)}
				className="h-10 w-full rounded-full border border-transparent bg-muted/70 pl-10 pr-10 text-sm text-foreground outline-none transition-colors placeholder:text-muted-foreground focus:border-border focus:bg-muted [&::-webkit-search-cancel-button]:hidden"
			/>
			{value && (
				<button
					type="button"
					onClick={() => onChange("")}
					aria-label={t("clearSearch", "Clear search")}
					className="absolute right-3 top-1/2 grid h-6 w-6 -translate-y-1/2 place-items-center rounded-full text-muted-foreground transition-colors hover:text-foreground"
				>
					<X className="h-4 w-4" />
				</button>
			)}
		</label>
	);
}

function VisibilityToggle({
	active,
	onToggle,
}: Readonly<{ active: boolean; onToggle: () => void }>) {
	const { t } = useTranslation("common");
	const label = active
		? t("exitVisibilityMode", "Exit visibility mode")
		: t("showHideApps", "Show / hide apps");
	const Icon = active ? EyeOff : Eye;
	return (
		<Tooltip>
			<TooltipTrigger asChild>
				<Button
					variant="ghost"
					size="icon"
					aria-label={label}
					aria-pressed={active}
					onClick={onToggle}
					className={cn(
						"h-10 w-10 rounded-full",
						active
							? "bg-primary/10 text-primary hover:bg-primary/15"
							: "text-muted-foreground hover:bg-muted hover:text-foreground",
					)}
				>
					<Icon className="h-[17px] w-[17px]" />
				</Button>
			</TooltipTrigger>
			<TooltipContent>{label}</TooltipContent>
		</Tooltip>
	);
}

export function FilterBar({
	chips,
	active,
	onPick,
	grouped,
	onGroupedChange,
	sortMode,
	onSortToggle,
	showGroupToggle,
	compact,
	spaced,
}: Readonly<{
	chips: FilterChip[];
	active: string;
	onPick: (id: string) => void;
	grouped: boolean;
	onGroupedChange: (grouped: boolean) => void;
	sortMode: SortMode;
	onSortToggle: () => void;
	showGroupToggle: boolean;
	compact: boolean;
	spaced: boolean;
}>) {
	const { t } = useTranslation("common");
	const SortIcon = sortMode === "alpha" ? ArrowDownAZ : Clock;
	const sortLabel =
		sortMode === "alpha"
			? t("librarySortAlpha", "A–Z")
			: t("librarySortRecent", "Recently edited");
	return (
		<div
			className={cn(
				"flex items-center gap-2",
				spaced ? "mt-8" : "mt-3",
				compact
					? "-mx-4 overflow-x-auto px-4 [scrollbar-width:none]"
					: "flex-wrap",
			)}
		>
			{chips.map((chip) => (
				<FilterChipButton
					key={chip.id}
					chip={chip}
					on={chip.id === active}
					onPick={onPick}
				/>
			))}
			<div className="ml-auto flex shrink-0 items-center gap-4 text-[13px] text-muted-foreground">
				{showGroupToggle && !compact && (
					<GroupSwitch grouped={grouped} onChange={onGroupedChange} />
				)}
				<button
					type="button"
					onClick={onSortToggle}
					aria-label={compact ? sortLabel : undefined}
					className="flex items-center gap-1.5 transition-colors hover:text-foreground"
				>
					<SortIcon className="h-[15px] w-[15px]" />
					{!compact && sortLabel}
				</button>
			</div>
		</div>
	);
}

function FilterChipButton({
	chip,
	on,
	onPick,
}: Readonly<{ chip: FilterChip; on: boolean; onPick: (id: string) => void }>) {
	return (
		<button
			type="button"
			aria-pressed={on}
			onClick={() => onPick(chip.id)}
			className={cn(
				"flex h-[34px] shrink-0 items-center gap-[7px] rounded-full border px-3.5 text-[13px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-[3px] focus-visible:outline-primary",
				on
					? "border-foreground bg-foreground text-background"
					: "border-border bg-card text-foreground hover:bg-muted",
			)}
		>
			{chip.label}
			<span className="text-xs opacity-70">{chip.count}</span>
		</button>
	);
}

function GroupSwitch({
	grouped,
	onChange,
}: Readonly<{ grouped: boolean; onChange: (grouped: boolean) => void }>) {
	const { t } = useTranslation("common");
	return (
		<button
			type="button"
			role="switch"
			aria-checked={grouped}
			onClick={() => onChange(!grouped)}
			className="flex items-center gap-2 text-[13px] text-muted-foreground transition-colors hover:text-foreground"
		>
			<span
				className={cn(
					"flex h-5 w-[34px] rounded-full p-0.5 transition-colors",
					grouped ? "justify-end bg-primary" : "justify-start bg-border",
				)}
			>
				<span className="h-4 w-4 rounded-full bg-white shadow-[0_1px_2px_rgb(0_0_0/0.2)]" />
			</span>
			{t("libraryGroupByCategory", "Group by category")}
		</button>
	);
}
