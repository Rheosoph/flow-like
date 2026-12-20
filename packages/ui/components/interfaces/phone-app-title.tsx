"use client";

import { useTranslation } from "@flow-like/locales";
import {
	Check,
	ChevronDown,
	ChevronRight,
	Info,
	LayoutGrid,
} from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import { useInvoke } from "../../hooks/use-invoke";
import { normalizeRoutePath, routeLabel } from "../../lib/route-path";
import { cn } from "../../lib/utils";
import { useBackend } from "../../state/backend-state";
import type { IRouteMapping } from "../../state/backend-state/route-state";
import {
	PHONE_ROW,
	PHONE_TITLE_TRIGGER,
	PhoneSheet,
	PhoneSheetLabel,
	PhoneSheetSeparator,
} from "../app-shell/mobile/phone-sheet";
import { PHONE_LIBRARY_ROUTE } from "../app-shell/mobile/phone-tab-routes";
import { ShellLink } from "../app-shell/shell-link";
import { AppTypeMark } from "../ui/app-type-mark";
import { useMobileHeader } from "../ui/mobile-header";

export interface PhoneAppTitleProps {
	appId: string;
	routes?: readonly IRouteMapping[];
	currentRoutePath?: string;
	onNavigateRoute?: (path: string) => void;
}

/** The app's name, icon and type from the cached app list, which the sidebar reads too. */
function useAppIdentity(appId: string) {
	const backend = useBackend();
	const apps = useInvoke(backend.appState.getApps, backend.appState, []);
	return useMemo(() => {
		const entry = apps.data?.find(([app]) => app.id === appId);
		if (!entry) return null;
		const [app, metadata] = entry;
		const name = metadata?.name || app.id;
		return {
			name,
			initials: name.slice(0, 2).toUpperCase(),
			description: metadata?.description ?? "",
			icon: metadata?.icon ?? undefined,
			type: app.app_type,
		};
	}, [apps.data, appId]);
}

function PageRows({
	routes,
	currentRoutePath,
	onPick,
}: Readonly<{
	routes: readonly IRouteMapping[];
	currentRoutePath?: string;
	onPick: (path: string) => void;
}>) {
	const { t } = useTranslation("nav");
	const home = t("mobile.app.home", "Home");
	const current = normalizeRoutePath(currentRoutePath);
	const sorted = useMemo(
		() => [...routes].sort((a, b) => a.path.localeCompare(b.path)),
		[routes],
	);
	return (
		<>
			<PhoneSheetLabel>{t("mobile.app.pages", "Pages")}</PhoneSheetLabel>
			{sorted.map((route) => {
				const selected = normalizeRoutePath(route.path) === current;
				return (
					<button
						key={route.path}
						type="button"
						aria-current={selected ? "page" : undefined}
						onClick={() => onPick(route.path)}
						className={cn(PHONE_ROW, "capitalize", selected && "bg-muted")}
					>
						<span className="min-w-0 flex-1 truncate">
							{routeLabel(route.path, home)}
						</span>
						{selected && <Check aria-hidden />}
					</button>
				);
			})}
			<PhoneSheetSeparator />
		</>
	);
}

/**
 * An app's name in the phone's app bar. It opens a sheet with the app's pages, what the app is,
 * and the way back to all apps, which the desktop shows around the page instead.
 */
export function PhoneAppTitle({
	appId,
	routes = [],
	currentRoutePath,
	onNavigateRoute,
}: Readonly<PhoneAppTitleProps>) {
	const { t } = useTranslation("nav");
	const app = useAppIdentity(appId);
	const [open, setOpen] = useState(false);
	const close = useCallback(() => setOpen(false), []);
	const pick = useCallback(
		(path: string) => {
			setOpen(false);
			onNavigateRoute?.(path);
		},
		[onNavigateRoute],
	);
	if (!app) return null;
	return (
		<>
			<button
				type="button"
				onClick={() => setOpen(true)}
				aria-label={t("mobile.app.trigger", "{{app}}: pages and details", {
					app: app.name,
				})}
				aria-haspopup="dialog"
				className={PHONE_TITLE_TRIGGER}
			>
				<AppTypeMark
					type={app.type}
					size={26}
					src={app.icon}
					fallback={app.initials}
					hideBadge
				/>
				<span className="truncate text-[17px] font-semibold">{app.name}</span>
				<ChevronDown
					aria-hidden
					className="size-3.5 shrink-0 text-muted-foreground"
				/>
			</button>
			<PhoneSheet open={open} onOpenChange={setOpen} title={app.name}>
				<div className="flex items-center gap-3 px-2 pt-1 pb-3">
					<AppTypeMark
						type={app.type}
						size={44}
						src={app.icon}
						fallback={app.initials}
					/>
					<div className="min-w-0 flex-1">
						<p className="truncate text-[17px] font-semibold">{app.name}</p>
						{app.description && (
							<p className="line-clamp-2 text-[13px] text-muted-foreground">
								{app.description}
							</p>
						)}
					</div>
				</div>
				{onNavigateRoute && routes.length > 1 && (
					<PageRows
						routes={routes}
						currentRoutePath={currentRoutePath}
						onPick={pick}
					/>
				)}
				<ShellLink
					href={`/store?id=${encodeURIComponent(appId)}`}
					onClick={close}
					className={PHONE_ROW}
				>
					<Info aria-hidden />
					<span className="flex-1">
						{t("mobile.app.about", "About this app")}
					</span>
					<ChevronRight aria-hidden className="text-muted-foreground" />
				</ShellLink>
				<ShellLink
					href={PHONE_LIBRARY_ROUTE}
					onClick={close}
					className={PHONE_ROW}
				>
					<LayoutGrid aria-hidden />
					<span className="flex-1">
						{t("mobile.app.allApps", "All my apps")}
					</span>
					<ChevronRight aria-hidden className="text-muted-foreground" />
				</ShellLink>
			</PhoneSheet>
		</>
	);
}

/**
 * Puts the app in the phone's app bar for a page that draws its own header, so the bar names the
 * app instead of standing empty above it. A page parked in the background stays out of the bar.
 */
export function PhoneAppHeader({
	active,
	appId,
	routes,
	currentRoutePath,
	onNavigateRoute,
}: Readonly<PhoneAppTitleProps & { active: boolean }>) {
	useMobileHeader(
		active
			? {
					title: (
						<PhoneAppTitle
							appId={appId}
							routes={routes}
							currentRoutePath={currentRoutePath}
							onNavigateRoute={onNavigateRoute}
						/>
					),
				}
			: undefined,
		[active, appId, routes, currentRoutePath, onNavigateRoute],
	);
	return null;
}
