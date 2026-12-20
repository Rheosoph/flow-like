"use client";

import { ChevronRightIcon, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "../../lib/utils";

/** A titled, rounded block of rows: the bot panel's and the storage/data lists' shared look. */
export function ListGroup({
	title,
	action,
	children,
	className,
}: Readonly<{
	title?: ReactNode;
	/** A small control at the right of the title, such as "New table". */
	action?: ReactNode;
	children: ReactNode;
	className?: string;
}>) {
	return (
		<section className={cn("flex flex-col gap-2", className)}>
			{(title || action) && (
				<div className="flex min-h-6 items-center justify-between gap-2 px-1">
					{title && (
						<h3 className="truncate text-[0.8125rem] font-semibold text-muted-foreground">
							{title}
						</h3>
					)}
					{action}
				</div>
			)}
			<div className="flex flex-col divide-y divide-border overflow-hidden rounded-xl border bg-card">
				{children}
			</div>
		</section>
	);
}

/** The square tile at the start of a row. */
export function ListRowIcon({
	icon: Icon,
	className,
}: Readonly<{ icon: LucideIcon; className?: string }>) {
	return (
		<span
			className={cn(
				"grid size-8 shrink-0 place-items-center rounded-lg bg-muted text-muted-foreground",
				className,
			)}
		>
			<Icon className="size-4" aria-hidden />
		</span>
	);
}

export interface ListRowProps {
	/** The tile at the start; `icon` draws the default one. */
	media?: ReactNode;
	icon?: LucideIcon;
	label: ReactNode;
	/** A line under the label. */
	hint?: ReactNode;
	/** A short answer at the right, before the chevron. */
	value?: ReactNode;
	/** Marks the row whose page is open beside the list. */
	active?: boolean;
	/** Makes the row a button that opens something; it then shows a chevron. */
	onOpen?: () => void;
	/** Controls of its own at the end (outside the row's button), such as a ⋯ menu. */
	trailing?: ReactNode;
	disabled?: boolean;
	className?: string;
}

/** One row: tile, label and hint, a value, and either a chevron (it opens something) or its own controls. */
export function ListRow({
	media,
	icon,
	label,
	hint,
	value,
	active,
	onOpen,
	trailing,
	disabled,
	className,
}: Readonly<ListRowProps>) {
	const body = (
		<>
			{media ?? (icon && <ListRowIcon icon={icon} />)}
			<span className="flex min-w-0 flex-1 flex-col">
				<span className="truncate text-[0.9375rem] leading-snug">{label}</span>
				{hint && (
					<span className="mt-0.5 truncate text-[0.8125rem] leading-snug text-muted-foreground">
						{hint}
					</span>
				)}
			</span>
			{value !== undefined && value !== null && value !== "" && (
				<span className="max-w-[40%] shrink-0 truncate text-sm text-muted-foreground tabular-nums">
					{value}
				</span>
			)}
		</>
	);
	const inner = "flex min-h-13 min-w-0 flex-1 items-center gap-3 py-2.5 pl-3.5";
	return (
		<div
			className={cn(
				"flex min-w-0 items-center",
				active && "bg-muted",
				disabled && "opacity-60",
				className,
			)}
		>
			{onOpen ? (
				<button
					type="button"
					aria-current={active ? "page" : undefined}
					disabled={disabled}
					onClick={onOpen}
					className={cn(
						inner,
						"pr-3.5 text-left transition-colors hover:bg-muted/50 focus-visible:bg-muted/50 focus-visible:outline-none disabled:pointer-events-none",
						trailing && "pr-1",
					)}
				>
					{body}
					{!trailing && (
						<ChevronRightIcon
							className="size-4 shrink-0 text-muted-foreground"
							aria-hidden
						/>
					)}
				</button>
			) : (
				<div className={cn(inner, "pr-3.5", trailing && "pr-1")}>{body}</div>
			)}
			{trailing && (
				<div className="flex shrink-0 items-center pr-2">{trailing}</div>
			)}
		</div>
	);
}
