"use client";

import { useTranslation } from "@flow-like/locales";
import { PinIcon, SearchIcon, SparklesIcon } from "lucide-react";
import Link from "next/link";
import { type ReactNode, useCallback } from "react";
import type { INavigationItemState } from "../../../lib/config-nav";
import type {
	SectionBadge,
	SectionSearchHit,
	SectionSuggestion,
	SectionTone,
} from "../../../lib/config-sections";
import { cn } from "../../../lib/utils";
import { lockGlyph } from "../permission/config-nav-row";

export function sectionHref(appId: string, href: string, hash?: string) {
	return `${href}?id=${encodeURIComponent(appId)}${hash ? `#${hash}` : ""}`;
}

const BADGE_TONE: Record<SectionBadge["tone"], string> = {
	critical: "bg-destructive/15 text-destructive",
	warning: "bg-amber-500/15 text-amber-700 dark:text-amber-400",
};

/** What needs you in a section, as a count. */
export function SectionCountBadge({
	badge,
	className,
}: Readonly<{ badge: SectionBadge; className?: string }>) {
	return (
		<span
			aria-hidden
			className={cn(
				"inline-flex h-4.5 min-w-4.5 shrink-0 items-center justify-center rounded-full px-1 text-[11px] font-semibold leading-none tabular-nums",
				BADGE_TONE[badge.tone],
				className,
			)}
		>
			{badge.count}
		</span>
	);
}

/** Read-out of a section's badge or marker, for links whose badge is decorative. */
export function useSectionStatusText() {
	const { t } = useTranslation("settings");
	return useCallback(
		(badge?: SectionBadge, marked?: boolean) => {
			if (badge)
				return t("configShell.needsYouCount", "{{count}} need you", {
					count: badge.count,
				});
			if (marked) return t("configShell.hasNews", "has an update");
			return undefined;
		},
		[t],
	);
}

export function PinToggle({
	item,
	pinned,
	disabled,
	onToggle,
	className,
}: Readonly<{
	item: INavigationItemState;
	pinned: boolean;
	disabled?: boolean;
	onToggle: () => void;
	className?: string;
}>) {
	const { t } = useTranslation("settings");
	const label = pinned
		? t("configShell.unpinSection", "Unpin {{label}}", { label: item.label })
		: disabled
			? t("configShell.pinsFull", "Unpin a section first to pin {{label}}", {
					label: item.label,
				})
			: t("configShell.pinSection", "Pin {{label}}", { label: item.label });
	return (
		<button
			type="button"
			aria-pressed={pinned}
			aria-label={label}
			title={label}
			disabled={disabled && !pinned}
			onClick={onToggle}
			className={cn(
				"grid shrink-0 place-items-center rounded-md outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-40",
				pinned
					? "text-primary hover:bg-primary/10"
					: "text-muted-foreground hover:bg-muted hover:text-foreground",
				className,
			)}
		>
			<PinIcon aria-hidden className={cn("size-4", pinned && "fill-current")} />
		</button>
	);
}

const SUGGESTION_TONE: Record<SectionTone | "habit", string> = {
	critical: "bg-destructive/15 text-destructive",
	warning: "bg-amber-500/15 text-amber-700 dark:text-amber-400",
	info: "bg-muted text-foreground/80",
	habit: "bg-primary/10 text-primary",
};

/** Why a suggestion is there, in one line. */
export function useSuggestionReason() {
	const { t } = useTranslation("settings");
	return useCallback(
		(suggestion: SectionSuggestion) => {
			if (suggestion.kind === "habit")
				return t(
					"configShell.habitReason",
					"You usually open it after {{section}}",
					{ section: suggestion.after.label },
				);
			const { signal, more } = suggestion;
			const base = signal.subject
				? `${signal.label} · ${signal.subject}`
				: signal.label;
			return more > 0
				? t("configShell.reasonAndMore", "{{reason}}, and {{count}} more", {
						reason: base,
						count: more,
					})
				: base;
		},
		[t],
	);
}

export function SuggestionCard({
	appId,
	suggestion,
	onNavigate,
	onLockClick,
	className,
}: Readonly<{
	appId: string;
	suggestion: SectionSuggestion;
	onNavigate: () => void;
	onLockClick: (item: INavigationItemState) => void;
	className?: string;
}>) {
	const reasonOf = useSuggestionReason();
	const { item } = suggestion;
	const Icon = item.icon;
	const tone = suggestion.kind === "habit" ? "habit" : suggestion.signal.tone;
	const body = (
		<>
			<span
				aria-hidden
				className={cn(
					"grid size-9 shrink-0 place-items-center rounded-lg",
					SUGGESTION_TONE[tone],
				)}
			>
				{suggestion.kind === "habit" ? (
					<SparklesIcon className="size-4" />
				) : (
					<Icon className="size-4" />
				)}
			</span>
			<span className="flex min-w-0 flex-1 flex-col gap-0.5 leading-snug">
				<span className="truncate text-sm font-medium text-foreground">
					{item.label}
				</span>
				<span className="line-clamp-2 text-xs text-muted-foreground">
					{reasonOf(suggestion)}
				</span>
			</span>
		</>
	);
	const classes = cn(
		"flex min-w-0 items-center gap-3 rounded-xl border bg-card/60 p-3 text-left outline-none transition-colors hover:border-primary/40 hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring",
		className,
	);
	if (item.lock)
		return (
			<button
				type="button"
				className={classes}
				onClick={() => onLockClick(item)}
			>
				{body}
			</button>
		);
	return (
		<Link
			href={sectionHref(appId, item.href)}
			onClick={onNavigate}
			className={classes}
		>
			{body}
		</Link>
	);
}

export function SectionSearchInput({
	value,
	onChange,
	onSubmit,
	className,
	inputClassName,
}: Readonly<{
	value: string;
	onChange: (value: string) => void;
	onSubmit: () => void;
	className?: string;
	inputClassName?: string;
}>) {
	const { t } = useTranslation("settings");
	const label = t(
		"configShell.searchPlaceholder",
		"Find a section or a setting",
	);
	return (
		<label className={cn("relative block", className)}>
			<SearchIcon
				aria-hidden
				className="pointer-events-none absolute top-1/2 left-3.5 size-4 -translate-y-1/2 text-muted-foreground"
			/>
			<input
				type="search"
				value={value}
				onChange={(event) => onChange(event.target.value)}
				onKeyDown={(event) => {
					if (event.key === "Enter") {
						event.preventDefault();
						onSubmit();
					}
				}}
				placeholder={label}
				aria-label={label}
				className={cn(
					"w-full rounded-full border-0 bg-muted pr-4 pl-10 text-foreground outline-none placeholder:text-muted-foreground focus-visible:ring-1 focus-visible:ring-ring/70",
					inputClassName,
				)}
			/>
		</label>
	);
}

export function SearchHits({
	appId,
	hits,
	rowClassName,
	onNavigate,
	onLockClick,
}: Readonly<{
	appId: string;
	hits: readonly SectionSearchHit[];
	rowClassName: string;
	onNavigate: () => void;
	onLockClick: (item: INavigationItemState) => void;
}>) {
	const { t } = useTranslation("settings");
	return (
		<div className="flex flex-col gap-1">
			<p
				aria-live="polite"
				className="px-2 pb-1 text-xs font-medium text-muted-foreground"
			>
				{hits.length === 0
					? t("configShell.noMatches", "No section or setting matches")
					: t("configShell.matchCount", "{{count}} matches", {
							count: hits.length,
						})}
			</p>
			{hits.map((hit) => (
				<SearchHitRow
					key={`${hit.item.href}#${hit.anchor?.hash ?? ""}:${hit.anchor?.label ?? ""}`}
					appId={appId}
					hit={hit}
					className={rowClassName}
					onNavigate={onNavigate}
					onLockClick={onLockClick}
				/>
			))}
		</div>
	);
}

function SearchHitRow({
	appId,
	hit,
	className,
	onNavigate,
	onLockClick,
}: Readonly<{
	appId: string;
	hit: SectionSearchHit;
	className: string;
	onNavigate: () => void;
	onLockClick: (item: INavigationItemState) => void;
}>) {
	const { item, anchor } = hit;
	const Icon = item.icon;
	const LockGlyph = item.lock ? lockGlyph(item.lock.kind) : null;
	const content: ReactNode = (
		<>
			<span
				aria-hidden
				className="grid size-8 shrink-0 place-items-center rounded-lg bg-muted"
			>
				<Icon className="size-4" />
			</span>
			<span className="min-w-0 flex-1 truncate">
				{anchor?.label ?? item.label}
			</span>
			<span className="shrink-0 truncate text-xs text-muted-foreground">
				{anchor ? item.label : item.group}
			</span>
			{LockGlyph && (
				<LockGlyph aria-hidden className="size-3.5 text-muted-foreground" />
			)}
		</>
	);
	const classes = cn(
		"flex items-center gap-3 rounded-lg px-2 text-left outline-none transition-colors hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring",
		className,
	);
	if (item.lock)
		return (
			<button
				type="button"
				className={classes}
				onClick={() => onLockClick(item)}
			>
				{content}
			</button>
		);
	return (
		<Link
			href={sectionHref(appId, item.href, anchor?.hash)}
			onClick={onNavigate}
			className={classes}
		>
			{content}
		</Link>
	);
}
