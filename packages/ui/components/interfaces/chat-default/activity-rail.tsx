"use client";

import { useTranslation } from "@flow-like/locales";
import ChevronDown from "lucide-react/dist/esm/icons/chevron-down.js";
import { Children, type ComponentProps, Fragment, type ReactNode } from "react";
import { cn } from "../../../lib/utils";
import type { PlanStepStatus } from "./chat-db";
import { ReasoningBody } from "./reasoning-viewer";

export function useStatusLabel() {
	const { t } = useTranslation("chat");
	return (status: PlanStepStatus) =>
		({
			planned: t("toolActivity.status.planned", "Planned"),
			progress: t("toolActivity.status.progress", "In progress"),
			done: t("toolActivity.status.done", "Completed"),
			failed: t("toolActivity.status.failed", "Not completed"),
		})[status];
}

/**
 * Where a step happened, on the rail: a category icon, an app's icon or a bot's face. Status is
 * carried by the ring alone, so done work stays neutral and colour means "live" or "needs you".
 */
export function StepNode({
	status,
	attention = false,
	shape = "circle",
	children,
}: Readonly<{
	status: PlanStepStatus;
	attention?: boolean;
	shape?: "circle" | "tile";
	children: ReactNode;
}>) {
	const label = useStatusLabel()(status);
	const round = shape === "circle" ? "rounded-full" : "rounded-md";
	return (
		<span
			role="img"
			aria-label={label}
			title={label}
			className={cn(
				"relative flex size-5 shrink-0 items-center justify-center bg-background text-muted-foreground [&>svg]:size-2.75",
				round,
				attention
					? "bg-primary/10 text-primary ring-[1.5px] ring-primary/70"
					: status === "failed"
						? "border border-dashed border-muted-foreground/45 text-muted-foreground/70"
						: "ring-1 ring-border",
				!attention && status === "progress" && "text-foreground",
				!attention && status === "planned" && "text-muted-foreground/50",
			)}
		>
			{children}
			{status === "progress" && !attention && (
				<span
					aria-hidden
					className={cn(
						"pointer-events-none absolute -inset-1 ring-[1.5px] ring-primary/50 motion-safe:animate-pulse-soft",
						shape === "circle" ? "rounded-full" : "rounded-lg",
					)}
				/>
			)}
		</span>
	);
}

/** One row of the thread: its node on the rail, the step beside it and the duration on the right. */
export function RailRow({
	node,
	aside,
	className,
	children,
	...props
}: ComponentProps<"div"> & { node: ReactNode; aside?: ReactNode }) {
	return (
		<div
			className={cn(
				"group/rail relative grid gap-x-3 pb-4 last:pb-0 text-[13px] leading-5 motion-safe:animate-in motion-safe:fade-in motion-safe:duration-300",
				aside
					? "grid-cols-[1.25rem_minmax(0,1fr)_auto]"
					: "grid-cols-[1.25rem_minmax(0,1fr)]",
				className,
			)}
			{...props}
		>
			<span
				aria-hidden
				className="absolute top-6 bottom-1 left-[9.5px] w-px bg-border/70 group-last/rail:hidden"
			/>
			<span className="flex h-5 items-center">{node}</span>
			<div className="min-w-0">{children}</div>
			{aside && (
				<span className="flex h-5 items-center font-mono text-[11.5px] tabular-nums text-muted-foreground/70">
					{aside}
				</span>
			)}
		</div>
	);
}

/** The run's progress while it works: settled steps over all of them. */
export function ProgressRing({
	value,
	total,
}: Readonly<{ value: number; total: number }>) {
	const circumference = 2 * Math.PI * 6;
	const progress = total > 0 ? Math.max(0.1, Math.min(1, value / total)) : 0.1;
	return (
		<svg
			viewBox="0 0 16 16"
			className="size-4 shrink-0 -rotate-90"
			aria-hidden="true"
		>
			<circle
				cx="8"
				cy="8"
				r="6"
				fill="none"
				strokeWidth="1.5"
				stroke="currentColor"
				className="text-border"
			/>
			<circle
				cx="8"
				cy="8"
				r="6"
				fill="none"
				strokeWidth="1.5"
				strokeLinecap="round"
				stroke="currentColor"
				strokeDasharray={circumference}
				strokeDashoffset={circumference * (1 - progress)}
				className="text-primary transition-[stroke-dashoffset] duration-500 motion-safe:animate-pulse-soft"
			/>
		</svg>
	);
}

/** Inline facts separated by middots; empty entries drop out. */
export function DotList({
	className,
	children,
}: Readonly<{ className?: string; children: ReactNode }>) {
	const items = Children.toArray(children).filter(Boolean);
	if (!items.length) return null;
	return (
		<div
			className={cn(
				"flex min-w-0 flex-wrap items-center gap-x-1.5 text-[12.5px] leading-5 text-muted-foreground",
				className,
			)}
		>
			{items.map((item, index) => (
				<Fragment key={(item as { key?: string }).key ?? index}>
					{index > 0 && (
						<span aria-hidden className="text-muted-foreground/50">
							·
						</span>
					)}
					{item}
				</Fragment>
			))}
		</div>
	);
}

/** The text toggle that opens a step's reasoning under its row. */
export function DetailsToggle({
	controls,
	expanded,
	onToggle,
}: Readonly<{ controls: string; expanded: boolean; onToggle: () => void }>) {
	const { t } = useTranslation("chat");
	return (
		<button
			type="button"
			onClick={onToggle}
			aria-expanded={expanded}
			aria-controls={controls}
			className="inline-flex shrink-0 items-center gap-0.5 rounded text-muted-foreground/80 underline-offset-2 hover:text-foreground hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40"
		>
			{t("common:details", "Details")}
			<ChevronDown
				className={cn("size-3 transition-transform", expanded && "rotate-180")}
				aria-hidden="true"
			/>
		</button>
	);
}

export function DetailsBody({
	id,
	reasoning,
}: Readonly<{ id: string; reasoning: string }>) {
	return (
		<div id={id} className="pt-1">
			<ReasoningBody reasoning={reasoning} compact />
		</div>
	);
}
