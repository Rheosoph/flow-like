"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ChevronDownIcon,
	LayoutGridIcon,
	PinIcon,
	SparklesIcon,
	XIcon,
} from "lucide-react";
import Link from "next/link";
import { useMemo } from "react";
import type { IApp, IMetadata } from "../../../lib";
import type { INavigationItemState } from "../../../lib/config-nav";
import {
	type SectionBadge,
	canPinMore,
	groupSections,
} from "../../../lib/config-sections";
import { cn, sanitizeImageUrl } from "../../../lib/utils";
import type { IBot } from "../../../state/backend-state/bot-state";
import {
	PhoneSheet,
	PhoneSheetLabel,
} from "../../app-shell/mobile/phone-sheet";
import { BotWorkspaceAvatar } from "../../identity/bot-workspace-brand";
import { AppTypeMark } from "../../ui/app-type-mark";
import { useMobileHeader } from "../../ui/mobile-header";
import { ConfigNavRow } from "../permission/config-nav-row";
import {
	RecentChip,
	type SectionsBrowserProps,
	useSectionSearch,
} from "./all-sections-panel";
import {
	PinToggle,
	SearchHits,
	SectionCountBadge,
	SectionSearchInput,
	SuggestionCard,
	sectionHref,
	useSectionStatusText,
} from "./section-parts";

/** Puts the section picker in the phone header, and Use App in its capsule. */
export function ConfigPhoneHeader({
	app,
	metadata,
	bot,
	section,
	expanded,
	onOpen,
	useAppHref,
}: Readonly<{
	app?: IApp;
	metadata?: IMetadata;
	bot?: IBot;
	section: string;
	expanded: boolean;
	onOpen: () => void;
	useAppHref: string | null;
}>) {
	const { t } = useTranslation("settings");
	const appName = metadata?.name ?? "";
	const icon = metadata?.icon;
	useMobileHeader(
		{
			title: (
				<button
					type="button"
					onClick={onOpen}
					aria-haspopup="dialog"
					aria-expanded={expanded}
					aria-label={t(
						"configShell.pickerLabel",
						"{{section}} in {{app}}. Show all sections",
						{ section, app: appName },
					)}
					className="flex h-11 min-w-0 max-w-full items-center gap-2 rounded-full px-2.5 text-foreground outline-none transition-colors hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring"
				>
					{bot ? (
						<BotWorkspaceAvatar bot={bot} size={24} />
					) : (
						<AppTypeMark
							type={app?.app_type}
							size={24}
							src={sanitizeImageUrl(icon ?? undefined, "/app-logo.webp")}
							fallback={appName.substring(0, 2).toUpperCase()}
						/>
					)}
					<span className="flex min-w-0 flex-col items-start text-left leading-tight">
						<span className="max-w-full truncate text-[15px] font-semibold">
							{section}
						</span>
						<span className="max-w-full truncate text-xs text-muted-foreground">
							{appName}
						</span>
					</span>
					<ChevronDownIcon
						aria-hidden
						className="size-3.5 shrink-0 text-muted-foreground"
					/>
				</button>
			),
			right: useAppHref ? (
				<Link
					href={useAppHref}
					aria-label={t("common:useApp", "Use App")}
					title={t("common:useApp", "Use App")}
					className="grid place-items-center text-primary!"
				>
					<SparklesIcon aria-hidden />
				</Link>
			) : undefined,
		},
		[
			app?.app_type,
			appName,
			icon,
			bot,
			section,
			expanded,
			onOpen,
			useAppHref,
			t,
		],
	);
	return null;
}

const PHONE_BADGE_TONE: Record<SectionBadge["tone"], string> = {
	critical: "bg-destructive text-background",
	warning: "bg-amber-500 text-amber-950",
};

function PhoneTab({
	appId,
	item,
	active,
	badge,
	marked,
	onLockClick,
}: Readonly<{
	appId: string;
	item: INavigationItemState;
	active: boolean;
	badge?: SectionBadge;
	marked: boolean;
	onLockClick: (item: INavigationItemState) => void;
}>) {
	const statusText = useSectionStatusText();
	const Icon = item.icon;
	const status = statusText(badge, marked);
	const label = status ? `${item.label}, ${status}` : item.label;
	const classes = cn(
		"flex w-17 flex-col items-center gap-0.5 rounded-xl outline-none focus-visible:ring-2 focus-visible:ring-ring",
		active ? "text-foreground" : "text-muted-foreground",
	);
	const body = (
		<>
			<span
				className={cn(
					"relative flex h-8 w-14 items-center justify-center rounded-full transition-colors",
					active && "bg-muted",
				)}
			>
				<Icon
					aria-hidden
					strokeWidth={active ? 2.25 : 1.9}
					className="size-5.5"
				/>
				{badge ? (
					<span
						aria-hidden
						className={cn(
							"absolute -top-1 right-1.5 flex h-4.5 min-w-4.5 items-center justify-center rounded-full px-1 text-[10px] font-bold tabular-nums ring-2 ring-background",
							PHONE_BADGE_TONE[badge.tone],
						)}
					>
						{badge.count}
					</span>
				) : marked ? (
					<span
						aria-hidden
						className="absolute top-0.5 right-3 size-2 rounded-full bg-primary ring-2 ring-background"
					/>
				) : null}
			</span>
			<span
				className={cn(
					"max-w-full truncate px-0.5 text-[11px]",
					active ? "font-semibold" : "font-medium",
				)}
			>
				{item.label}
			</span>
		</>
	);
	if (item.lock)
		return (
			<button
				type="button"
				aria-label={label}
				className={classes}
				onClick={() => onLockClick(item)}
			>
				{body}
			</button>
		);
	return (
		<Link
			href={sectionHref(appId, item.href)}
			aria-label={label}
			aria-current={active ? "page" : undefined}
			className={classes}
		>
			{body}
		</Link>
	);
}

/** The phone's tab bar inside an app's config: the first four pins and "All". */
export function ConfigPhoneTabs({
	appId,
	tabs,
	activeHref,
	badges,
	marked,
	allActive,
	onOpenAll,
	onLockClick,
}: Readonly<{
	appId: string;
	tabs: readonly INavigationItemState[];
	activeHref?: string;
	badges: ReadonlyMap<string, SectionBadge>;
	marked: ReadonlySet<string>;
	allActive: boolean;
	onOpenAll: () => void;
	onLockClick: (item: INavigationItemState) => void;
}>) {
	const { t } = useTranslation("settings");
	return (
		<nav
			aria-label={t("configShell.pinnedSections", "Pinned sections")}
			data-fl-phone-tabs
			className="flex shrink-0 justify-center gap-1 bg-background pt-1.5 pb-[calc(0.5rem+var(--fl-safe-bottom,0px))] md:hidden"
		>
			{tabs.map((item) => (
				<PhoneTab
					key={item.href}
					appId={appId}
					item={item}
					active={!allActive && item.href === activeHref}
					badge={badges.get(item.href)}
					marked={marked.has(item.href)}
					onLockClick={onLockClick}
				/>
			))}
			<button
				type="button"
				onClick={onOpenAll}
				aria-haspopup="dialog"
				aria-label={t("configShell.allSections", "All sections")}
				className={cn(
					"flex w-17 flex-col items-center gap-0.5 rounded-xl outline-none focus-visible:ring-2 focus-visible:ring-ring",
					allActive ? "text-foreground" : "text-muted-foreground",
				)}
			>
				<span
					className={cn(
						"flex h-8 w-14 items-center justify-center rounded-full transition-colors",
						allActive && "bg-muted",
					)}
				>
					<LayoutGridIcon
						aria-hidden
						strokeWidth={allActive ? 2.25 : 1.9}
						className="size-5.5"
					/>
				</span>
				<span
					className={cn(
						"text-[11px]",
						allActive ? "font-semibold" : "font-medium",
					)}
				>
					{t("configShell.all", "All")}
				</span>
			</button>
		</nav>
	);
}

/**
 * Shown on a phone over a section the tab bar does not hold: one tap pins it,
 * or moves an already pinned section into the bar.
 */
export function PinNotice({
	item,
	pinned,
	displaced,
	onPin,
	onDismiss,
}: Readonly<{
	item: INavigationItemState;
	pinned: boolean;
	displaced?: INavigationItemState;
	onPin: () => void;
	onDismiss: () => void;
}>) {
	const { t } = useTranslation("settings");
	const text = pinned
		? displaced
			? t(
					"configShell.noticeMoveIn",
					"{{label}} is pinned under All. Moving it in sends {{other}} there.",
					{ label: item.label, other: displaced.label },
				)
			: t("configShell.noticeMoveInRoom", "{{label}} is pinned under All.", {
					label: item.label,
				})
		: displaced
			? t(
					"configShell.noticePinSwap",
					"{{label}} isn’t in your tab bar. Pinning it moves {{other}} to All.",
					{ label: item.label, other: displaced.label },
				)
			: t(
					"configShell.noticePin",
					"{{label}} isn’t in your tab bar. Pin it for one-tap access.",
					{ label: item.label },
				);
	return (
		<div className="mx-3 mt-2 flex shrink-0 items-center gap-2 rounded-2xl border border-dashed border-primary/40 bg-primary/5 py-1.5 pr-1 pl-3.5 md:hidden">
			<p className="min-w-0 flex-1 text-sm leading-snug">{text}</p>
			<button
				type="button"
				onClick={onPin}
				className="inline-flex h-10 shrink-0 items-center gap-1.5 rounded-full bg-muted px-4 text-sm font-semibold text-primary outline-none transition-colors hover:bg-muted/70 focus-visible:ring-2 focus-visible:ring-ring"
			>
				<PinIcon aria-hidden className="size-4" />
				{pinned
					? t("configShell.moveIn", "Move in")
					: t("configShell.pin", "Pin")}
			</button>
			<button
				type="button"
				onClick={onDismiss}
				aria-label={t("configShell.dismiss", "Not now")}
				title={t("configShell.dismiss", "Not now")}
				className="grid size-10 shrink-0 place-items-center rounded-full text-muted-foreground outline-none transition-colors hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
			>
				<XIcon aria-hidden className="size-4" />
			</button>
		</div>
	);
}

/** Every section in a bottom sheet: search, Suggested, Recent, then each group with pins. */
export function AllSectionsSheet({
	open,
	onOpenChange,
	appId,
	items,
	activeHref,
	anchors,
	pins,
	badges,
	marked,
	suggestions,
	recent,
	onTogglePin,
	onNavigate,
	onLockClick,
	about,
}: Readonly<
	SectionsBrowserProps & {
		open: boolean;
		onOpenChange: (open: boolean) => void;
	}
>) {
	const { t } = useTranslation("settings");
	const search = useSectionSearch(appId, items, anchors, onNavigate);
	const groups = useMemo(() => groupSections(items), [items]);
	const roomForPins = canPinMore(pins);
	const title = t("configShell.allSections", "All sections");

	return (
		<PhoneSheet
			open={open}
			onOpenChange={(next) => {
				if (!next) search.setQuery("");
				onOpenChange(next);
			}}
			title={title}
			className="gap-3"
		>
			<div className="flex items-center gap-2 pt-0.5 pl-2">
				<p aria-hidden className="m-0 flex-1 text-[17px] font-semibold">
					{title}
				</p>
				<button
					type="button"
					onClick={() => onOpenChange(false)}
					aria-label={t("common:close", "Close")}
					className="grid size-11 shrink-0 place-items-center rounded-full bg-muted text-foreground outline-none transition-colors hover:bg-muted/70 focus-visible:ring-2 focus-visible:ring-ring"
				>
					<XIcon aria-hidden className="size-4.5" />
				</button>
			</div>
			<SectionSearchInput
				value={search.query}
				onChange={search.setQuery}
				onSubmit={search.openFirst}
				inputClassName="h-11 text-base"
			/>
			{search.searching ? (
				<SearchHits
					appId={appId}
					hits={search.hits}
					rowClassName="min-h-12 text-[15px]"
					onNavigate={onNavigate}
					onLockClick={onLockClick}
				/>
			) : (
				<>
					{suggestions.length > 0 && (
						<section className="flex flex-col gap-2">
							<PhoneSheetLabel>
								{t("configShell.suggested", "Suggested")}
							</PhoneSheetLabel>
							{suggestions.map((suggestion) => (
								<SuggestionCard
									key={suggestion.item.href}
									appId={appId}
									suggestion={suggestion}
									onNavigate={onNavigate}
									onLockClick={onLockClick}
									className="rounded-2xl"
								/>
							))}
						</section>
					)}
					{recent.length > 0 && (
						<section className="flex flex-col gap-2">
							<PhoneSheetLabel>
								{t("configShell.recent", "Recent")}
							</PhoneSheetLabel>
							<div className="-mx-3 flex gap-2 overflow-x-auto px-3 [scrollbar-width:none]">
								{recent.map((item) => (
									<RecentChip
										key={item.href}
										appId={appId}
										item={item}
										onNavigate={onNavigate}
										onLockClick={onLockClick}
										className="h-11 px-4"
									/>
								))}
							</div>
						</section>
					)}
					{groups.map(({ group, items: groupItems }) => (
						<section key={group} aria-label={group} className="flex flex-col">
							<PhoneSheetLabel>{group}</PhoneSheetLabel>
							{groupItems.map((item) => {
								const badge = badges.get(item.href);
								return (
									<div key={item.href} className="flex items-center gap-1">
										<div className="min-w-0 flex-1">
											<ConfigNavRow
												item={item}
												appId={appId}
												variant="phone"
												active={item.href === activeHref}
												onNavigate={onNavigate}
												onLockClick={onLockClick}
												trailing={
													badge ? (
														<SectionCountBadge
															badge={badge}
															className="ml-auto"
														/>
													) : marked.has(item.href) ? (
														<span className="ml-auto size-2 shrink-0 rounded-full bg-primary" />
													) : undefined
												}
											/>
										</div>
										<PinToggle
											item={item}
											pinned={pins.includes(item.href)}
											disabled={!roomForPins}
											onToggle={() => onTogglePin(item.href)}
											className="size-11 rounded-xl"
										/>
									</div>
								);
							})}
						</section>
					))}
					{about && <div className="flex flex-col gap-2">{about}</div>}
					<p className="m-0 px-2 text-[13px] leading-snug text-muted-foreground">
						{t(
							"configShell.sheetFooter",
							"The tab bar shows your first four pins. Pins are saved on this device.",
						)}
					</p>
				</>
			)}
		</PhoneSheet>
	);
}
