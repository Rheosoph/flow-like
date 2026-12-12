"use client";

import {
	Activity,
	BookOpen,
	Bot,
	Box,
	Cable,
	ChevronRight,
	CircleDot,
	Command,
	Compass,
	FileText,
	LayoutGrid,
	LayoutTemplate,
	type LucideIcon,
	MessagesSquare,
	MoreHorizontal,
	Send,
	Server,
	Settings,
	Store,
	Table2,
	User,
	Workflow,
} from "lucide-react";
import * as React from "react";
import type { SpotlightKind } from "../../lib/spotlight/kinds";
import { highlightParts } from "../../lib/spotlight/rank";
import { cn } from "../../lib/utils";
import { type SpotlightItem, itemKind } from "../../state/spotlight-state";

function isComponent(icon: unknown): icon is LucideIcon {
	return (
		typeof icon === "function" ||
		(typeof icon === "object" &&
			icon !== null &&
			!React.isValidElement(icon) &&
			"render" in icon)
	);
}

const KIND_ICON: Record<SpotlightKind, LucideIcon> = {
	app: LayoutGrid,
	board: Workflow,
	page: FileText,
	node: Box,
	table: Table2,
	event: Cable,
	template: LayoutTemplate,
	run: Activity,
	store: Store,
	bot: Bot,
	chat: MessagesSquare,
	person: User,
	device: Server,
	nav: Compass,
	setting: Settings,
	command: Command,
	option: CircleDot,
	doc: BookOpen,
	ask: Send,
};

export function SpotlightGlyph({
	item,
	size = "sm",
	selected = false,
}: Readonly<{
	item: SpotlightItem;
	size?: "sm" | "lg";
	selected?: boolean;
}>) {
	const box = size === "lg" ? "size-10 rounded-lg" : "size-7 rounded-md";
	const iconSize = size === "lg" ? "size-5" : "size-4";
	if (item.avatar)
		return (
			<span
				className={cn(
					"flex shrink-0 items-center justify-center overflow-hidden",
					box,
				)}
				aria-hidden
			>
				{item.avatar}
			</span>
		);
	if (item.iconUrl)
		return (
			<img
				src={item.iconUrl}
				alt=""
				className={cn("shrink-0 border border-border/60 object-cover", box)}
				draggable={false}
			/>
		);
	const icon = item.icon ?? KIND_ICON[itemKind(item)];
	return (
		<span
			aria-hidden
			className={cn(
				"flex shrink-0 items-center justify-center border border-border/60",
				selected
					? "bg-background text-foreground"
					: "bg-muted/60 text-muted-foreground",
				item.tone === "danger" && "text-destructive",
				box,
			)}
		>
			{isComponent(icon)
				? React.createElement(icon, { className: iconSize })
				: icon}
		</span>
	);
}

export function Key({
	children,
	className,
}: Readonly<{ children: React.ReactNode; className?: string }>) {
	return (
		<kbd
			className={cn(
				"inline-flex h-5 min-w-5 items-center justify-center rounded border border-border/70 bg-muted/50 px-1 font-sans text-[11px] font-medium leading-none text-muted-foreground",
				className,
			)}
		>
			{children}
		</kbd>
	);
}

export function Highlighted({
	text,
	query,
}: Readonly<{ text: string; query: string }>) {
	const parts = React.useMemo(() => highlightParts(text, query), [text, query]);
	return (
		<>
			{parts.map((part, index) =>
				part.hit ? (
					<mark
						// biome-ignore lint/suspicious/noArrayIndexKey: parts never reorder
						key={index}
						className="rounded-[2px] bg-primary/15 text-foreground"
					>
						{part.text}
					</mark>
				) : (
					// biome-ignore lint/suspicious/noArrayIndexKey: parts never reorder
					<React.Fragment key={index}>{part.text}</React.Fragment>
				),
			)}
		</>
	);
}

export interface SpotlightRowProps {
	id: string;
	item: SpotlightItem;
	query: string;
	selected: boolean;
	kindLabel: (kind: SpotlightKind) => string;
	onHover: () => void;
	onPick: () => void;
	/** Opens the row's actions where there is no keyboard; small screens only. */
	onMore?: () => void;
	moreLabel?: string;
	selectedRef?: React.Ref<HTMLDivElement>;
}

export const SpotlightRow = React.memo(function SpotlightRow({
	id,
	item,
	query,
	selected,
	kindLabel,
	onHover,
	onPick,
	onMore,
	moreLabel,
	selectedRef,
}: Readonly<SpotlightRowProps>) {
	const kind = itemKind(item);
	const drills = Boolean(item.scope);
	return (
		// biome-ignore lint/a11y/useKeyWithClickEvents: the combobox input owns the keyboard
		<div
			id={id}
			ref={selected ? selectedRef : undefined}
			// biome-ignore lint/a11y/useSemanticElements: an option of the combobox listbox, which a native select cannot host
			role="option"
			aria-selected={selected}
			aria-disabled={item.disabled || undefined}
			data-selected={selected}
			tabIndex={-1}
			onMouseMove={selected ? undefined : onHover}
			onMouseDown={(event) => event.preventDefault()}
			onClick={onPick}
			className={cn(
				"group/row mx-2 flex min-h-11 cursor-pointer select-none items-center gap-3 rounded-lg px-2.5 py-1.5 text-sm",
				selected ? "bg-accent text-accent-foreground" : "text-foreground",
				item.disabled && "cursor-default opacity-50",
			)}
		>
			<SpotlightGlyph item={item} selected={selected} />
			<span className="flex min-w-0 flex-1 items-baseline gap-2">
				<span
					className={cn(
						"truncate font-medium",
						item.tone === "danger" && "text-destructive",
					)}
				>
					<Highlighted text={item.label} query={query} />
				</span>
				{item.context && (
					<span className="truncate text-xs text-muted-foreground">
						{item.context}
					</span>
				)}
			</span>
			{item.shortcut ? (
				<Key className="shrink-0">{item.shortcut}</Key>
			) : (
				<span className="hidden shrink-0 text-xs text-muted-foreground sm:inline">
					{kindLabel(kind)}
				</span>
			)}
			{drills && (
				<ChevronRight
					aria-hidden
					className="size-4 shrink-0 text-muted-foreground"
				/>
			)}
			{onMore && (
				<button
					type="button"
					aria-label={moreLabel}
					onMouseDown={(event) => event.preventDefault()}
					onClick={(event) => {
						event.stopPropagation();
						onMore();
					}}
					className="-mr-1 flex size-8 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-background md:hidden"
				>
					<MoreHorizontal className="size-4" />
				</button>
			)}
		</div>
	);
});
