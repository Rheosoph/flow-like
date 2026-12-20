"use client";

import {
	ChevronLeftIcon,
	ChevronRightIcon,
	type LucideIcon,
} from "lucide-react";
import { type ReactNode, useId } from "react";
import { cn } from "../../lib/utils";
import { Button } from "../ui/button";
import { Switch } from "../ui/switch";

const ROW = "flex min-h-13 w-full items-center gap-3 px-3.5 py-2.5 text-left";

interface RowParts {
	icon: LucideIcon;
	label: ReactNode;
	/** A line under the label. */
	hint?: ReactNode;
	/** The section's current answer, at the right. */
	value?: ReactNode;
}

function RowIcon({ icon: Icon }: Readonly<{ icon: LucideIcon }>) {
	return (
		<span className="grid size-8 shrink-0 place-items-center rounded-lg bg-muted text-muted-foreground">
			<Icon className="size-4" aria-hidden />
		</span>
	);
}

function RowText({
	label,
	hint,
}: Readonly<{ label: ReactNode; hint?: ReactNode }>) {
	return (
		<span className="flex min-w-0 flex-1 flex-col">
			<span className="text-[0.9375rem] leading-snug wrap-break-word">
				{label}
			</span>
			{hint && (
				<span className="mt-0.5 text-[0.8125rem] leading-snug text-muted-foreground wrap-break-word">
					{hint}
				</span>
			)}
		</span>
	);
}

function RowValue({ value }: Readonly<{ value?: ReactNode }>) {
	if (value === undefined || value === null || value === "") return null;
	return (
		<span className="max-w-[45%] shrink-0 truncate text-sm text-muted-foreground">
			{value}
		</span>
	);
}

/** A titled block of rows on the bot's card. */
export function PanelGroup({
	title,
	children,
}: Readonly<{ title: string; children: ReactNode }>) {
	return (
		<section aria-label={title} className="flex flex-col gap-2">
			<h3 className="px-1 text-[0.8125rem] font-semibold text-muted-foreground">
				{title}
			</h3>
			<div className="flex flex-col divide-y divide-border overflow-hidden rounded-xl border bg-card">
				{children}
			</div>
		</section>
	);
}

/** A row that only tells, with room for its own control at the end. */
export function PanelRow({
	children,
	...parts
}: Readonly<RowParts & { children?: ReactNode }>) {
	return (
		<div className={ROW}>
			<RowIcon icon={parts.icon} />
			<RowText label={parts.label} hint={parts.hint} />
			<RowValue value={parts.value} />
			{children}
		</div>
	);
}

/** A row that opens its section's page. */
export function PanelLinkRow({
	onOpen,
	...parts
}: Readonly<RowParts & { onOpen: () => void }>) {
	return (
		<button
			type="button"
			className={cn(
				ROW,
				"transition-colors hover:bg-muted/50 focus-visible:bg-muted/50 focus-visible:outline-none",
			)}
			onClick={onOpen}
		>
			<RowIcon icon={parts.icon} />
			<RowText label={parts.label} hint={parts.hint} />
			<RowValue value={parts.value} />
			<ChevronRightIcon
				className="size-4 shrink-0 text-muted-foreground"
				aria-hidden
			/>
		</button>
	);
}

/** A row that turns something on or off. */
export function PanelSwitchRow({
	icon,
	label,
	hint,
	checked,
	disabled,
	onCheckedChange,
}: Readonly<{
	icon: LucideIcon;
	label: string;
	hint?: ReactNode;
	checked: boolean;
	disabled?: boolean;
	onCheckedChange: (checked: boolean) => void;
}>) {
	const id = useId();
	return (
		<div className={ROW}>
			<RowIcon icon={icon} />
			<RowText label={<label htmlFor={id}>{label}</label>} hint={hint} />
			<Switch
				id={id}
				checked={checked}
				disabled={disabled}
				onCheckedChange={onCheckedChange}
			/>
		</div>
	);
}

/** The sentence a section's page opens with. */
export function PanelPageIntro({
	children,
}: Readonly<{ children: ReactNode }>) {
	return (
		<p className="px-1 text-sm leading-relaxed text-muted-foreground">
			{children}
		</p>
	);
}

/** A page's top bar: back to where it came from at the left, its title in the middle. */
export function PanelPageBar({
	back,
	backLabel,
	title,
	trailing,
	onBack,
}: Readonly<{
	/** The page it goes back to, beside the chevron. */
	back: string;
	backLabel: string;
	title?: ReactNode;
	trailing?: ReactNode;
	onBack: () => void;
}>) {
	return (
		<div className="relative flex h-12 shrink-0 items-center gap-0.5 px-1.5">
			<Button
				type="button"
				variant="ghost"
				className="h-9 max-w-[30%] gap-0.5 rounded-full pr-3 pl-1.5 text-[0.9375rem] font-normal text-primary hover:text-primary"
				onClick={onBack}
				aria-label={backLabel}
				title={backLabel}
			>
				<ChevronLeftIcon className="size-5" aria-hidden />
				<span className="truncate">{back}</span>
			</Button>
			{title && (
				<h3 className="pointer-events-none absolute inset-x-0 mx-auto w-fit max-w-[40%] truncate text-center text-base font-semibold">
					{title}
				</h3>
			)}
			{trailing && <span className="ml-auto">{trailing}</span>}
		</div>
	);
}
