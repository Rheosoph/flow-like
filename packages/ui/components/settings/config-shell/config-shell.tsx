"use client";

import { useTranslation } from "@flow-like/locales";
import { Minimize2Icon } from "lucide-react";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import {
	type ReactNode,
	Suspense,
	useCallback,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useAppPermissions } from "../../../hooks/use-app-permissions";
import { useDeveloperMode } from "../../../hooks/use-developer-mode";
import type { IApp, IMetadata } from "../../../lib";
import {
	CONFIG_ROUTES,
	type INavigationItem,
	type INavigationItemState,
	isConfigRouteActive,
} from "../../../lib/config-nav";
import {
	configRouteFillsHeight,
	configRouteOpensMaximized,
} from "../../../lib/config-route";
import {
	SETTINGS_HREF,
	buildSuggestions,
	desktopTabs,
	moveIntoPhoneBar,
	phoneBarDisplaced,
	phoneTabs,
	pinSection,
	recentSections,
	sectionBadges,
	unpinSection,
} from "../../../lib/config-sections";
import { RolePermissions } from "../../../lib/permission/role-permission";
import type { IAppVisibility } from "../../../lib/schema/app/app";
import { cn } from "../../../lib/utils";
import { useRequestBotDen } from "../../../state/bot-den";
import {
	BotWorkspaceBlock,
	useWorkspaceBot,
} from "../../identity/bot-workspace-brand";
import { Button } from "../../ui/button";
import { Skeleton } from "../../ui/skeleton";
import { TooltipProvider } from "../../ui/tooltip";
import { useProjectAttention } from "../dashboard/use-project-attention";
import { ForkNavBlock } from "../forking/fork-nav-block";
import { PermissionLockDialog, SectionLockedPanel } from "../permission";
import { VisibilityUpgradeDialog } from "../visibility-status/visibility-upgrade-dialog";
import { AllSectionsPanel } from "./all-sections-panel";
import {
	AllSectionsSheet,
	ConfigPhoneHeader,
	ConfigPhoneTabs,
	PinNotice,
} from "./config-phone";
import { ConfigTopBar } from "./config-top-bar";
import { sectionHref } from "./section-parts";
import { useConfigNav, useSectionAnchors } from "./use-config-nav";

export interface ConfigShellProps {
	appId: string | null;
	app?: IApp;
	metadata?: IMetadata;
	metadataLoading: boolean;
	/** Sections as the host resolved them for this app's visibility, plan and role. */
	items: readonly INavigationItemState[];
	visibility: IAppVisibility;
	useAppHref: string | null;
	/** Rendered in the desktop bar, such as the app's quick actions. */
	quickActions?: ReactNode;
	/** Shown above every page, such as a pending store review. */
	banner?: ReactNode;
	/** Sections that carry a dot, such as Publishing while a review is open. */
	markedSections?: readonly string[];
	/** A swipe in from the right edge opens all sections (the iOS app). */
	edgeSwipe?: boolean;
	onVisibilityChanged: (
		item: INavigationItem,
		next: IAppVisibility,
	) => Promise<void> | void;
	children: ReactNode;
}

const NO_MARKS: readonly string[] = [];

function itemsFor(
	hrefs: readonly string[],
	byHref: ReadonlyMap<string, INavigationItemState>,
): INavigationItemState[] {
	return hrefs
		.map((href) => byHref.get(href))
		.filter((item): item is INavigationItemState => !!item);
}

/** Locks page scroll from md up, so only the config content scrolls. */
function useDesktopScrollLock() {
	useEffect(() => {
		const apply = () => {
			const desktop = window.matchMedia("(min-width: 768px)").matches;
			document.body.style.overflowY = desktop ? "hidden" : "";
			document.documentElement.style.overflowY = desktop ? "hidden" : "";
		};
		apply();
		window.addEventListener("resize", apply);
		return () => {
			window.removeEventListener("resize", apply);
			document.body.style.overflowY = "";
			document.documentElement.style.overflowY = "";
		};
	}, []);
}

function useEdgeSwipe(enabled: boolean, open: boolean, onSwipe: () => void) {
	const start = useRef<{ x: number; y: number } | null>(null);
	useEffect(() => {
		if (!enabled) return;
		const onTouchStart = (event: TouchEvent) => {
			const touch = event.changedTouches[0];
			if (touch) start.current = { x: touch.clientX, y: touch.clientY };
		};
		const onTouchEnd = (event: TouchEvent) => {
			const from = start.current;
			start.current = null;
			const touch = event.changedTouches[0];
			if (!from || !touch || open) return;
			if (!window.matchMedia("(max-width: 767px)").matches) return;
			const dx = touch.clientX - from.x;
			const dy = Math.abs(touch.clientY - from.y);
			if (from.x >= window.innerWidth - 24 && dx < -40 && dy < 30) onSwipe();
		};
		window.addEventListener("touchstart", onTouchStart, { passive: true });
		window.addEventListener("touchend", onTouchEnd, { passive: true });
		return () => {
			window.removeEventListener("touchstart", onTouchStart);
			window.removeEventListener("touchend", onTouchEnd);
		};
	}, [enabled, open, onSwipe]);
}

function useMaximized(route: string, flow: string | null) {
	const [card, setCard] = useState(false);
	// The deploy wizard opens maximized; its toggle is a choice of its own, so
	// leaving the wizard hands the page back as the user left it.
	const wizard = configRouteOpensMaximized(route, flow);
	const [wizardMaximized, setWizardMaximized] = useState(true);
	useEffect(() => {
		if (!wizard) setWizardMaximized(true);
	}, [wizard]);
	return wizard
		? ([wizardMaximized, setWizardMaximized] as const)
		: ([card, setCard] as const);
}

function PageSkeleton() {
	return (
		<div className="space-y-4">
			<Skeleton className="h-8 w-full" />
			<Skeleton className="h-32 w-full" />
			<Skeleton className="h-24 w-full" />
		</div>
	);
}

/**
 * The frame around every page of an app's config, shared by both hosts.
 *
 * Desktop: one bar with the app, the pinned sections as tabs (with what needs
 * you as counts), a temporary tab for an unpinned section, "All sections",
 * Settings and Use App; the page gets the rest of the window. Phone: the
 * section picker in the header, the first four pins and "All" as bottom tabs,
 * and every section in a sheet.
 */
export function ConfigShell({
	appId,
	app,
	metadata,
	metadataLoading,
	items,
	visibility,
	useAppHref,
	quickActions,
	banner,
	markedSections = NO_MARKS,
	edgeSwipe = false,
	onVisibilityChanged,
	children,
}: Readonly<ConfigShellProps>) {
	const { t } = useTranslation("settings");
	const router = useRouter();
	const currentRoute = usePathname() ?? CONFIG_ROUTES.dashboard;
	const searchParams = useSearchParams();
	const id = appId ?? "";
	const permissions = useAppPermissions(appId);
	const { developerMode } = useDeveloperMode();
	const workspaceBot = useWorkspaceBot(app);
	const anchors = useSectionAnchors();
	const { signals } = useProjectAttention(id, { poll: false });

	const contentRef = useRef<HTMLDivElement>(null);
	const [panelOpen, setPanelOpen] = useState(false);
	const [sheetOpen, setSheetOpen] = useState(false);
	useRequestBotDen(!sheetOpen, contentRef);
	useDesktopScrollLock();

	const [maximized, setMaximized] = useMaximized(
		currentRoute,
		searchParams.get("flow"),
	);
	const [lockedItem, setLockedItem] = useState<INavigationItemState | null>(
		null,
	);
	const [dismissedNotice, setDismissedNotice] = useState<string | null>(null);

	const byHref = useMemo(
		() => new Map(items.map((item) => [item.href, item])),
		[items],
	);
	const activeItem = useMemo(
		() => items.find((item) => isConfigRouteActive(item.href, currentRoute)),
		[items, currentRoute],
	);
	const activeHref = activeItem?.href;
	const settingsItem = byHref.get(SETTINGS_HREF);

	const nav = useConfigNav({
		appId,
		items,
		activeHref,
		developerMode,
		sellsInStore: (app?.price ?? 0) > 0 && permissions.isOwner,
	});
	const { pins, setPins } = nav;

	const badges = useMemo(() => sectionBadges(signals), [signals]);
	const marked = useMemo(() => new Set(markedSections), [markedSections]);

	const desktopHrefs = useMemo(() => desktopTabs(pins), [pins]);
	const phoneHrefs = useMemo(() => phoneTabs(pins), [pins]);
	const shownOnDesktop = useMemo(
		() => new Set([...desktopHrefs, SETTINGS_HREF]),
		[desktopHrefs],
	);
	const shownOnPhone = useMemo(() => new Set(phoneHrefs), [phoneHrefs]);

	const suggestionsFor = useCallback(
		(shown: ReadonlySet<string>) =>
			buildSuggestions({
				items,
				activeHref,
				signals,
				shownInBar: shown,
				badges,
				habits: nav.habits,
			}),
		[items, activeHref, signals, badges, nav.habits],
	);
	const desktopSuggestions = useMemo(
		() => suggestionsFor(shownOnDesktop),
		[suggestionsFor, shownOnDesktop],
	);
	const phoneSuggestions = useMemo(
		() => suggestionsFor(shownOnPhone),
		[suggestionsFor, shownOnPhone],
	);
	const desktopRecent = useMemo(
		() => recentSections(nav.recent, items, activeHref, shownOnDesktop),
		[nav.recent, items, activeHref, shownOnDesktop],
	);
	const phoneRecent = useMemo(
		() => recentSections(nav.recent, items, activeHref, shownOnPhone),
		[nav.recent, items, activeHref, shownOnPhone],
	);

	// biome-ignore lint/correctness/useExhaustiveDependencies: a new page closes whatever list led to it.
	useEffect(() => {
		setPanelOpen(false);
		setSheetOpen(false);
	}, [currentRoute]);

	const openSheet = useCallback(() => setSheetOpen(true), []);
	useEdgeSwipe(edgeSwipe, sheetOpen, openSheet);

	const openLocked = useCallback((item: INavigationItemState) => {
		setPanelOpen(false);
		setSheetOpen(false);
		setLockedItem(item);
	}, []);
	const closeLists = useCallback(() => {
		setPanelOpen(false);
		setSheetOpen(false);
	}, []);
	const togglePin = useCallback(
		(href: string) =>
			setPins(
				pins.includes(href) ? unpinSection(pins, href) : pinSection(pins, href),
			),
		[pins, setPins],
	);
	const closeTemporary = useCallback(() => {
		const back =
			nav.recent.find(
				(href) => href !== activeHref && shownOnDesktop.has(href),
			) ??
			desktopHrefs[0] ??
			CONFIG_ROUTES.dashboard;
		router.push(sectionHref(id, back));
	}, [nav.recent, activeHref, shownOnDesktop, desktopHrefs, router, id]);

	const unlock = useCallback(
		async (item: INavigationItem, next: IAppVisibility) => {
			await onVisibilityChanged(item, next);
		},
		[onVisibilityChanged],
	);

	const about = (
		<>
			{workspaceBot && (
				<BotWorkspaceBlock
					bot={workspaceBot}
					onNavigate={(href) => {
						closeLists();
						router.push(href);
					}}
				/>
			)}
			<ForkNavBlock
				app={app}
				canEdit={permissions.canStrict(RolePermissions.Owner)}
				onNavigate={closeLists}
			/>
		</>
	);
	const hasAbout = !!workspaceBot || !!app?.forked_from;

	const browser = {
		appId: id,
		items,
		activeHref,
		anchors,
		pins,
		badges,
		marked,
		onTogglePin: togglePin,
		onNavigate: closeLists,
		onLockClick: openLocked,
		about: hasAbout ? about : undefined,
	};

	// A section the nav locks must stay locked when reached another way — a
	// pasted URL, the command palette, a deep link from Home.
	const lockedSection = activeItem?.lock ? (
		<SectionLockedPanel
			feature={activeItem.label}
			kind={activeItem.lock.kind}
			description={activeItem.lock.reason}
			missing={
				activeItem.lock.kind === "permission" ? activeItem.lock.missing : []
			}
			roleName={permissions.roleName}
			action={
				activeItem.lock.kind === "visibility" ? (
					<Button onClick={() => openLocked(activeItem)}>
						{t("common:unlockLabel", "Unlock {{label}}", {
							label: activeItem.label,
						})}
					</Button>
				) : undefined
			}
		/>
	) : null;

	const showNotice =
		!!activeItem &&
		!activeItem.lock &&
		!shownOnPhone.has(activeItem.href) &&
		dismissedNotice !== activeItem.href;
	const fillsHeight = configRouteFillsHeight(currentRoute);

	return (
		<TooltipProvider>
			<main className="relative flex h-full min-h-0 w-full flex-1 flex-col overflow-hidden">
				{!maximized && (
					<ConfigTopBar
						appId={id}
						app={app}
						metadata={metadata}
						metadataLoading={metadataLoading}
						bot={workspaceBot}
						tabs={itemsFor(desktopHrefs, byHref)}
						pins={pins}
						activeItem={activeItem}
						settingsItem={settingsItem}
						badges={badges}
						marked={marked}
						panelOpen={panelOpen}
						onPanelOpenChange={setPanelOpen}
						panel={
							<AllSectionsPanel
								{...browser}
								suggestions={desktopSuggestions}
								recent={desktopRecent}
							/>
						}
						quickActions={quickActions}
						useAppHref={useAppHref}
						onMaximize={() => setMaximized(true)}
						onPin={togglePin}
						onCloseTemporary={closeTemporary}
						onLockClick={openLocked}
					/>
				)}
				<ConfigPhoneHeader
					app={app}
					metadata={metadata}
					bot={workspaceBot}
					section={activeItem?.label ?? metadata?.name ?? ""}
					expanded={sheetOpen}
					onOpen={openSheet}
					useAppHref={useAppHref}
				/>
				{showNotice && activeItem && (
					<PinNotice
						item={activeItem}
						pinned={pins.includes(activeItem.href)}
						displaced={byHref.get(phoneBarDisplaced(pins) ?? "")}
						onPin={() => setPins(moveIntoPhoneBar(pins, activeItem.href))}
						onDismiss={() => setDismissedNotice(activeItem.href)}
					/>
				)}

				<div ref={contentRef} className="relative flex min-h-0 flex-1 flex-col">
					{maximized && (
						<Button
							variant="ghost"
							size="icon"
							onClick={() => setMaximized(false)}
							aria-label={t("configShell.restore", "Show the section bar")}
							title={t("configShell.restore", "Show the section bar")}
							className="absolute top-3 right-3 z-20 hidden size-8 bg-background/80 md:inline-flex"
						>
							<Minimize2Icon aria-hidden className="size-4" />
						</Button>
					)}
					{banner && <div className="shrink-0 px-3 pt-3 md:px-8">{banner}</div>}
					<div
						className={
							fillsHeight
								? "flex min-h-0 flex-1 flex-col"
								: "min-h-0 flex-1 overflow-y-auto"
						}
					>
						<div
							className={cn(
								fillsHeight
									? "min-h-0 flex-1 overflow-hidden px-2 pt-2 md:px-4 md:pt-3 md:pb-3"
									: "px-3 pt-3 pb-8 md:px-8 md:pt-5",
								maximized && "md:pr-16",
							)}
						>
							<Suspense fallback={<PageSkeleton />}>
								<div key={id || "missing-app"} className="contents">
									{lockedSection ?? children}
								</div>
							</Suspense>
						</div>
					</div>
				</div>

				<ConfigPhoneTabs
					appId={id}
					tabs={itemsFor(phoneHrefs, byHref)}
					activeHref={activeHref}
					badges={badges}
					marked={marked}
					allActive={
						sheetOpen || (!!activeItem && !shownOnPhone.has(activeItem.href))
					}
					onOpenAll={openSheet}
					onLockClick={openLocked}
				/>
				<AllSectionsSheet
					open={sheetOpen}
					onOpenChange={setSheetOpen}
					{...browser}
					suggestions={phoneSuggestions}
					recent={phoneRecent}
				/>

				{appId && lockedItem?.lock?.kind === "visibility" && (
					<VisibilityUpgradeDialog
						appId={appId}
						open
						onOpenChange={(open) => {
							if (!open) setLockedItem(null);
						}}
						feature={lockedItem.label}
						reason={lockedItem.lock.reason}
						current={visibility}
						target={lockedItem.lock.target}
						onChanged={(next) => unlock(lockedItem, next)}
					/>
				)}
				{lockedItem?.lock?.kind === "permission" && (
					<PermissionLockDialog
						open
						onOpenChange={(open) => {
							if (!open) setLockedItem(null);
						}}
						feature={lockedItem.label}
						reason={lockedItem.lock.reason}
						missing={lockedItem.lock.missing}
						roleName={permissions.roleName}
					/>
				)}
			</main>
		</TooltipProvider>
	);
}
