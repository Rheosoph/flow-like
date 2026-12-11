"use client";

import { useTranslation } from "@flow-like/locales";
import { type ReactNode, useCallback } from "react";
import { cn } from "../../../../lib/utils";
import {
	Table,
	TableBody,
	TableHead,
	TableHeader,
	TableRow,
} from "../../../ui/table";
import { GovCard } from "./shell";
import type { GovSeverity } from "./types";

const DAY_FORMAT = new Intl.DateTimeFormat(undefined, {
	day: "numeric",
	month: "short",
});

const DATE_FORMAT = new Intl.DateTimeFormat(undefined, {
	day: "numeric",
	month: "short",
	year: "numeric",
});

function toDate(value: string | null | undefined) {
	if (!value) return null;
	const date = new Date(value);
	return Number.isNaN(date.getTime()) ? null : date;
}

/** "2 Dec" */
export function formatDay(value: string | null | undefined) {
	const date = toDate(value);
	return date ? DAY_FORMAT.format(date) : "";
}

/** "2 Dec 2026" */
export function formatDate(value: string | null | undefined) {
	const date = toDate(value);
	return date ? DATE_FORMAT.format(date) : "";
}

export function initialsOf(name: string | null | undefined) {
	const words = (name ?? "").trim().split(/\s+/).filter(Boolean);
	if (words.length === 0) return "?";
	if (words.length === 1) return words[0].slice(0, 2).toUpperCase();
	return `${words[0][0]}${words[words.length - 1][0]}`.toUpperCase();
}

export function percentOf(part: number, whole: number | null | undefined) {
	if (!whole || whole <= 0) return null;
	return Math.round((part / whole) * 100);
}

export function useSeverityLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(severity: GovSeverity) =>
			({
				blocking: t("govSeverityBlocking", "Blocking"),
				action: t("govSeverityAction", "Needs action"),
				upcoming: t("govSeverityUpcoming", "Coming up"),
			})[severity],
		[t],
	);
}

export function SectionHeading({
	id,
	title,
	note,
	className,
	children,
}: {
	id?: string;
	title: ReactNode;
	note?: ReactNode;
	className?: string;
	children?: ReactNode;
}) {
	return (
		<div
			className={cn("flex flex-wrap items-baseline gap-x-3 gap-y-1", className)}
		>
			<h2 id={id} className="text-[15px] font-semibold">
				{title}
			</h2>
			{note ? (
				<span className="text-xs text-muted-foreground">{note}</span>
			) : null}
			{children}
		</div>
	);
}

/** Card with a heading row; body content follows edge to edge. */
export function SectionCard({
	id,
	title,
	note,
	actions,
	children,
	className,
}: {
	id: string;
	title: ReactNode;
	note?: ReactNode;
	actions?: ReactNode;
	children: ReactNode;
	className?: string;
}) {
	return (
		<GovCard aria-labelledby={id} className={cn("overflow-hidden", className)}>
			<div className="flex flex-wrap items-center gap-3 px-5 pb-2.5 pt-4">
				<SectionHeading id={id} title={title} note={note} className="flex-1" />
				{actions}
			</div>
			{children}
		</GovCard>
	);
}

export const TD_CLASS = "px-4 py-2.5 text-sm";
export const TD_NUM_CLASS = "px-4 py-2.5 text-right text-sm tabular-nums";

export interface ProjectColumn {
	key: string;
	label: ReactNode;
	numeric?: boolean;
}

/** Table under a SectionCard heading; rows are TableRow/TableCell from the caller. */
export function ProjectTable({
	columns,
	children,
	minWidth = "min-w-[640px]",
}: {
	columns: ProjectColumn[];
	children: ReactNode;
	minWidth?: string;
}) {
	return (
		<Table className={minWidth}>
			<TableHeader>
				<TableRow className="hover:bg-transparent">
					{columns.map((column) => (
						<TableHead
							key={column.key}
							className={cn(
								"h-9 px-4 text-xs font-medium text-muted-foreground",
								column.numeric && "text-right",
							)}
						>
							{column.label}
						</TableHead>
					))}
				</TableRow>
			</TableHeader>
			<TableBody>{children}</TableBody>
		</Table>
	);
}

export function EmptyNote({
	children,
	className,
}: {
	children: ReactNode;
	className?: string;
}) {
	return (
		<p
			className={cn(
				"border-t border-border/60 px-5 py-4 text-sm text-muted-foreground",
				className,
			)}
		>
			{children}
		</p>
	);
}

export type StatDetailTone = "muted" | "good" | "warning" | "critical";

const DETAIL_TONE: Record<StatDetailTone, string> = {
	muted: "text-muted-foreground",
	good: "text-good",
	warning: "text-warning",
	critical: "text-critical",
};

function StatBody({
	label,
	value,
	detail,
	detailTone,
}: {
	label: ReactNode;
	value: ReactNode;
	detail?: ReactNode;
	detailTone: StatDetailTone;
}) {
	return (
		<>
			<span className="block text-xs text-muted-foreground">{label}</span>
			<span className="mt-1 block text-xl font-semibold tabular-nums">
				{value}
			</span>
			{detail ? (
				<span className={cn("mt-0.5 block text-xs", DETAIL_TONE[detailTone])}>
					{detail}
				</span>
			) : null}
		</>
	);
}

/** Small figure card; clickable when `onClick` is given. */
export function StatCard({
	label,
	value,
	detail,
	detailTone = "muted",
	onClick,
}: {
	label: ReactNode;
	value: ReactNode;
	detail?: ReactNode;
	detailTone?: StatDetailTone;
	onClick?: () => void;
}) {
	const body = (
		<StatBody
			label={label}
			value={value}
			detail={detail}
			detailTone={detailTone}
		/>
	);
	if (onClick)
		return (
			<button
				type="button"
				onClick={onClick}
				className="rounded-xl border bg-card px-4 py-3.5 text-left transition-colors hover:border-foreground/25 hover:bg-muted/40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			>
				{body}
			</button>
		);
	return <div className="rounded-xl border bg-card px-4 py-3.5">{body}</div>;
}

export function StatGrid({
	children,
	min = 180,
}: {
	children: ReactNode;
	min?: 180 | 200;
}) {
	return (
		<div
			className={cn(
				"grid gap-3",
				min === 180
					? "grid-cols-[repeat(auto-fit,minmax(180px,1fr))]"
					: "grid-cols-[repeat(auto-fit,minmax(200px,1fr))]",
			)}
		>
			{children}
		</div>
	);
}
