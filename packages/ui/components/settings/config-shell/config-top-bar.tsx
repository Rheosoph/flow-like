"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ChevronDownIcon,
	ChevronLeftIcon,
	LayoutGridIcon,
	Maximize2Icon,
	PinIcon,
	SparklesIcon,
	XIcon,
} from "lucide-react";
import Link from "next/link";
import type { ReactNode } from "react";
import type { IApp, IMetadata } from "../../../lib";
import { appDenProps } from "../../../lib/bot-den/app-targets";
import {
	CONFIG_ROUTES,
	type INavigationItemState,
} from "../../../lib/config-nav";
import { type SectionBadge, canPinMore } from "../../../lib/config-sections";
import { cn, sanitizeImageUrl } from "../../../lib/utils";
import type { IBot } from "../../../state/backend-state/bot-state";
import { BotWorkspaceAvatar } from "../../identity/bot-workspace-brand";
import { AppTypeMark } from "../../ui/app-type-mark";
import { Button } from "../../ui/button";
import {
	Popover,
	PopoverAnchor,
	PopoverContent,
	PopoverTrigger,
} from "../../ui/popover";
import { Skeleton } from "../../ui/skeleton";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../ui/tooltip";
import { VisibilityBadge } from "../dashboard/dashboard-primitives";
import { lockGlyph } from "../permission/config-nav-row";
import {
	SectionCountBadge,
	sectionHref,
	useSectionStatusText,
} from "./section-parts";

const TAB =
	"inline-flex h-8 shrink-0 items-center gap-1.5 rounded-md px-2.5 text-sm whitespace-nowrap outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring [&>svg]:size-4 [&>svg]:shrink-0";

export interface SectionTabProps {
	appId: string;
	item: INavigationItemState;
	active: boolean;
	badge?: SectionBadge;
	marked?: boolean;
	onLockClick: (item: INavigationItemState) => void;
	className?: string;
}

/** One section in the bar, with what needs you there as a count. */
export function SectionTab({
	appId,
	item,
	active,
	badge,
	marked,
	onLockClick,
	className,
}: Readonly<SectionTabProps>) {
	const statusText = useSectionStatusText();
	const Icon = item.icon;
	const status = statusText(badge, marked);
	const classes = cn(
		TAB,
		active
			? "bg-muted font-medium text-foreground"
			: "text-muted-foreground hover:bg-muted/60 hover:text-foreground",
		className,
	);
	const body = (
		<>
			<Icon aria-hidden />
			<span>{item.label}</span>
			{status && <span className="sr-only">, {status}</span>}
			{badge ? (
				<SectionCountBadge badge={badge} />
			) : marked ? (
				<span aria-hidden className="size-1.5 rounded-full bg-primary" />
			) : null}
		</>
	);
	if (item.lock) {
		const Glyph = lockGlyph(item.lock.kind);
		return (
			<button
				type="button"
				className={classes}
				title={item.lock.reason}
				onClick={() => onLockClick(item)}
			>
				{body}
				<Glyph aria-hidden className="size-3 text-muted-foreground" />
			</button>
		);
	}
	return (
		<Link
			href={sectionHref(appId, item.href)}
			aria-current={active ? "page" : undefined}
			className={classes}
		>
			{body}
		</Link>
	);
}

function AppIdentity({
	appId,
	app,
	metadata,
	loading,
	bot,
}: Readonly<{
	appId: string;
	app?: IApp;
	metadata?: IMetadata;
	loading: boolean;
	bot?: IBot;
}>) {
	const { t } = useTranslation("settings");
	const name = metadata?.name;
	return (
		<>
			<Link
				href="/library"
				aria-label={t("configShell.backToApps", "Back to your apps")}
				title={t("configShell.backToApps", "Back to your apps")}
				className="grid size-8 shrink-0 place-items-center rounded-md text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
			>
				<ChevronLeftIcon aria-hidden className="size-4" />
			</Link>
			<Link
				href={sectionHref(appId, CONFIG_ROUTES.dashboard)}
				className="flex min-w-0 shrink items-center gap-2 rounded-md pr-1 outline-none focus-visible:ring-2 focus-visible:ring-ring"
				{...appDenProps({ kind: "app", appId, id: appId, label: name })}
			>
				{bot ? (
					<BotWorkspaceAvatar bot={bot} size={26} />
				) : (
					<AppTypeMark
						type={app?.app_type}
						size={26}
						src={sanitizeImageUrl(
							metadata?.icon ?? undefined,
							"/app-logo.webp",
						)}
						fallback={(name ?? "").substring(0, 2).toUpperCase()}
					/>
				)}
				{loading && !name ? (
					<Skeleton className="h-4 w-24" />
				) : (
					<span className="max-w-56 truncate text-[15px] font-semibold">
						{name}
					</span>
				)}
			</Link>
			{app?.visibility && (
				<VisibilityBadge
					visibility={app.visibility}
					className="shrink-0 font-normal"
				/>
			)}
		</>
	);
}

function TemporaryTab({
	appId,
	item,
	badge,
	marked,
	canPin,
	onPin,
	onClose,
	onLockClick,
}: Readonly<{
	appId: string;
	item: INavigationItemState;
	badge?: SectionBadge;
	marked?: boolean;
	canPin: boolean;
	onPin: () => void;
	onClose: () => void;
	onLockClick: (item: INavigationItemState) => void;
}>) {
	const { t } = useTranslation("settings");
	const pinLabel = canPin
		? t("configShell.pinToBar", "Pin {{label}} to the bar", {
				label: item.label,
			})
		: t("configShell.pinsFull", "Unpin a section first to pin {{label}}", {
				label: item.label,
			});
	return (
		<span className="ml-1 inline-flex shrink-0 items-center rounded-md border border-dashed border-primary/40 bg-primary/5">
			<SectionTab
				appId={appId}
				item={item}
				active
				badge={badge}
				marked={marked}
				onLockClick={onLockClick}
				className="bg-transparent pr-1.5 text-primary"
			/>
			<button
				type="button"
				onClick={onPin}
				disabled={!canPin}
				aria-label={pinLabel}
				title={pinLabel}
				className="grid size-7 place-items-center rounded-md text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-40"
			>
				<PinIcon aria-hidden className="size-3.5" />
			</button>
			<button
				type="button"
				onClick={onClose}
				aria-label={t("configShell.closeTab", "Close {{label}}", {
					label: item.label,
				})}
				title={t("configShell.closeTab", "Close {{label}}", {
					label: item.label,
				})}
				className="mr-0.5 grid size-7 place-items-center rounded-md text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
			>
				<XIcon aria-hidden className="size-3.5" />
			</button>
		</span>
	);
}

export interface ConfigTopBarProps {
	appId: string;
	app?: IApp;
	metadata?: IMetadata;
	metadataLoading: boolean;
	bot?: IBot;
	/** Pinned sections in bar order, Settings excluded. */
	tabs: readonly INavigationItemState[];
	pins: readonly string[];
	activeItem?: INavigationItemState;
	settingsItem?: INavigationItemState;
	badges: ReadonlyMap<string, SectionBadge>;
	marked: ReadonlySet<string>;
	panel: ReactNode;
	panelOpen: boolean;
	onPanelOpenChange: (open: boolean) => void;
	quickActions?: ReactNode;
	useAppHref: string | null;
	onMaximize: () => void;
	onPin: (href: string) => void;
	onCloseTemporary: () => void;
	onLockClick: (item: INavigationItemState) => void;
}

/**
 * The desktop bar over every config page: the app, its pinned sections as
 * tabs, a temporary tab for an unpinned section, "All sections", then
 * Settings and Use App on the right.
 */
export function ConfigTopBar({
	appId,
	app,
	metadata,
	metadataLoading,
	bot,
	tabs,
	pins,
	activeItem,
	settingsItem,
	badges,
	marked,
	panel,
	panelOpen,
	onPanelOpenChange,
	quickActions,
	useAppHref,
	onMaximize,
	onPin,
	onCloseTemporary,
	onLockClick,
}: Readonly<ConfigTopBarProps>) {
	const { t } = useTranslation("settings");
	const temporary =
		activeItem &&
		activeItem.href !== settingsItem?.href &&
		!tabs.some((tab) => tab.href === activeItem.href)
			? activeItem
			: undefined;

	return (
		<Popover open={panelOpen} onOpenChange={onPanelOpenChange}>
			<PopoverAnchor asChild>
				<header className="hidden h-14 shrink-0 items-center gap-2 border-b bg-background/80 px-3 md:flex lg:px-5">
					<AppIdentity
						appId={appId}
						app={app}
						metadata={metadata}
						loading={metadataLoading}
						bot={bot}
					/>
					<span aria-hidden className="mx-1.5 h-5 w-px shrink-0 bg-border" />
					<nav
						aria-label={t("configShell.pinnedSections", "Pinned sections")}
						className="flex min-w-0 items-center"
					>
						<div className="flex min-w-0 items-center gap-0.5 overflow-x-auto py-1 [scrollbar-width:none]">
							{tabs.map((item) => (
								<SectionTab
									key={item.href}
									appId={appId}
									item={item}
									active={item.href === activeItem?.href}
									badge={badges.get(item.href)}
									marked={marked.has(item.href)}
									onLockClick={onLockClick}
								/>
							))}
						</div>
						{temporary && (
							<TemporaryTab
								appId={appId}
								item={temporary}
								badge={badges.get(temporary.href)}
								marked={marked.has(temporary.href)}
								canPin={canPinMore(pins)}
								onPin={() => onPin(temporary.href)}
								onClose={onCloseTemporary}
								onLockClick={onLockClick}
							/>
						)}
						<PopoverTrigger asChild>
							<button
								type="button"
								className={cn(
									TAB,
									"ml-1 border text-muted-foreground hover:bg-muted/60 hover:text-foreground",
									panelOpen && "border-primary/50 bg-muted/60 text-foreground",
								)}
							>
								<LayoutGridIcon aria-hidden />
								{t("configShell.allSections", "All sections")}
								<ChevronDownIcon aria-hidden className="size-3.5! opacity-70" />
							</button>
						</PopoverTrigger>
					</nav>
					<div className="ml-auto flex shrink-0 items-center gap-1.5 pl-2">
						{quickActions}
						{settingsItem && (
							<SectionTab
								appId={appId}
								item={settingsItem}
								active={settingsItem.href === activeItem?.href}
								badge={badges.get(settingsItem.href)}
								marked={marked.has(settingsItem.href)}
								onLockClick={onLockClick}
							/>
						)}
						{useAppHref && (
							<Button asChild size="sm" className="rounded-full px-4">
								<Link href={useAppHref}>
									<SparklesIcon aria-hidden className="size-4" />
									{t("common:useApp", "Use App")}
								</Link>
							</Button>
						)}
						<Tooltip>
							<TooltipTrigger asChild>
								<Button
									variant="ghost"
									size="icon"
									className="size-8"
									onClick={onMaximize}
									aria-label={t("configShell.maximize", "Maximize")}
								>
									<Maximize2Icon aria-hidden className="size-4" />
								</Button>
							</TooltipTrigger>
							<TooltipContent>
								{t("configShell.maximize", "Maximize")}
							</TooltipContent>
						</Tooltip>
					</div>
				</header>
			</PopoverAnchor>
			<PopoverContent
				align="start"
				sideOffset={0}
				className="w-(--radix-popover-trigger-width) overflow-hidden rounded-t-none rounded-b-xl border-t-0 p-0"
			>
				{panel}
			</PopoverContent>
		</Popover>
	);
}
