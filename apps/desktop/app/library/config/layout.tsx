"use client";

import {
	IAppVisibility,
	RolePermissions,
	toastError,
	useAppPermissions,
	useBackend,
	useDeveloperMode,
	useExecutionServiceOptional,
	useHub,
	useInvoke,
} from "@flow-like/flow-like-ui";
import {
	ConfigShell,
	QuickActionsMenu,
} from "@flow-like/flow-like-ui/components/settings/config-shell";
import { AppPublicationBanner } from "@flow-like/flow-like-ui/components/settings/visibility-status/app-publication-banner";
import {
	type AppPublicationRequestItem,
	type RawAppPublicationRequestItem,
	normalizeAppPublicationRequests,
} from "@flow-like/flow-like-ui/components/settings/visibility-status/app-publication-review-card";
import { useQuickAction } from "@flow-like/flow-like-ui/hooks/use-quick-action";
import {
	CONFIG_ROUTES,
	type INavigationItem,
	buildNavigationItems,
	configHref,
	resolveNavigationItems,
} from "@flow-like/flow-like-ui/lib/config-nav";
import { EVENT_CONFIG } from "@flow-like/flow-like-ui/lib/event-config";
import { useTranslation } from "@flow-like/locales";
import { useQuery } from "@tanstack/react-query";
import { useLiveQuery } from "dexie-react-hooks";
import { PlayCircleIcon } from "lucide-react";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useCallback, useEffect, useMemo, useState } from "react";
import { appsDB } from "../../../lib/apps-db";
import { isIosTauriRuntime } from "../../../lib/platform";

const PUBLISHING_MARK = [CONFIG_ROUTES.publishing];

export default function Id({
	children,
}: Readonly<{ children: React.ReactNode }>) {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const executionService = useExecutionServiceOptional();
	const searchParams = useSearchParams();
	const id = searchParams.get("id");
	const online = useLiveQuery(
		() =>
			appsDB.visibility
				.where("appId")
				.equals(id ?? "")
				.first(),
		[id ?? ""],
	) ?? { visibility: IAppVisibility.Offline };
	const currentRoute = usePathname();
	const router = useRouter();
	const metadata = useInvoke(
		backend.appState.getAppMeta,
		backend.appState,
		[id ?? ""],
		typeof id === "string",
	);
	const app = useInvoke(
		backend.appState.getApp,
		backend.appState,
		[id ?? ""],
		typeof id === "string",
	);

	const permissions = useAppPermissions(id);

	const settingsProfile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);

	const publicationRequests = useQuery<
		RawAppPublicationRequestItem[],
		Error,
		AppPublicationRequestItem[]
	>({
		queryKey: ["app-publication-requests", id],
		queryFn: async () => {
			if (!settingsProfile.data) throw new Error("Profile not loaded");
			// A local-only app has never been submitted, and the hub does not know it.
			if (id && (await backend.isLocalOnly?.(id))) return [];
			return backend.apiState.get<RawAppPublicationRequestItem[]>(
				settingsProfile.data.hub_profile,
				`apps/${id}/publication`,
			);
		},
		// Reading publication requests is Admin-only, and this query runs on every
		// route under /library/config — without the guard every ordinary member
		// pays a 403 for a badge they will never see.
		enabled:
			!!settingsProfile.data && !!id && permissions.can(RolePermissions.Admin),
		select: normalizeAppPublicationRequests,
	});

	const hasActivePublicationRequest = useMemo(
		() =>
			(publicationRequests.data ?? []).some(
				(r) => r.status === "pending" || r.status === "on_hold",
			),
		[publicationRequests.data],
	);

	const { developerMode } = useDeveloperMode();

	const visibility = online?.visibility ?? IAppVisibility.Offline;

	const permissionLockReason = useCallback(
		(item: INavigationItem) =>
			t(
				"yourRoleOnThisProjectCannotOpenLabelDescription",
				"Your role on this project cannot open {{label}}. {{description}}",
				{ label: item.label, description: item.description },
			),
		[t],
	);

	const { hub } = useHub();
	const devicesEnabled = hub?.standalone?.enabled === true;
	const hostCapabilities = useMemo(() => {
		const capabilities = new Set<string>();
		if (backend.offlineWritesState) capabilities.add("offlineWrites");
		if (devicesEnabled) capabilities.add("devices");
		return capabilities;
	}, [backend.offlineWritesState, devicesEnabled]);

	// Sections visible for this app's visibility, paywall and role. Sections
	// behind a gate stay in the list carrying a `lock`.
	const visibleNavItems = useMemo(
		() =>
			resolveNavigationItems(buildNavigationItems(t), {
				visibility,
				developerMode,
				isPaid: app.data?.price != null && app.data.price > 0,
				can: permissions.can,
				permissionLockReason,
				hostCapabilities,
			}),
		[
			visibility,
			app.data?.price,
			developerMode,
			t,
			permissions.can,
			permissionLockReason,
			hostCapabilities,
		],
	);

	// The nav reads the locally cached visibility, so mirror the new value right
	// away instead of waiting for the background app refetch to land, then take
	// the user to the section they originally clicked.
	const unlockSection = useCallback(
		async (item: INavigationItem, next: IAppVisibility) => {
			if (!id) return;
			await appsDB.visibility.put({ appId: id, visibility: next });
			router.push(`${item.href}?id=${id}`);
		},
		[id, router],
	);

	const [isIosTauri, setIsIosTauri] = useState(false);
	useEffect(() => {
		setIsIosTauri(isIosTauriRuntime());
	}, []);

	const events = useInvoke(
		backend.eventState.getEvents,
		backend.eventState,
		[id ?? ""],
		(id ?? "") !== "",
	);

	const routes = useInvoke(
		backend.routeState.getRoutes,
		backend.routeState,
		[id ?? ""],
		(id ?? "") !== "",
	);

	const usableEvents = useMemo(() => {
		const set = new Set<string>();
		for (const config of Object.values(EVENT_CONFIG)) {
			for (const eventType of Object.keys(config.useInterfaces)) {
				if (config.eventTypes.includes(eventType)) set.add(eventType);
			}
		}
		return set;
	}, []);

	const useAppHref = useMemo(() => {
		if (!id) return null;

		const activeEvents = (events.data ?? []).filter((event) => event.active);
		const activeEventsById = new Map(
			activeEvents.map((event) => [event.id, event] as const),
		);

		const hasUsableRoute = (routes.data ?? []).some((route) => {
			const routeEvent = activeEventsById.get(route.eventId);
			if (!routeEvent) return false;
			return (
				!!routeEvent.default_page_id || usableEvents.has(routeEvent.event_type)
			);
		});

		if (hasUsableRoute) {
			return `/use?id=${id}`;
		}

		const fallbackEvent = activeEvents.find((event) =>
			usableEvents.has(event.event_type),
		);
		if (!fallbackEvent) return null;

		return `/use?id=${id}&eventId=${fallbackEvent.id}`;
	}, [id, events.data, routes.data, usableEvents]);

	const { execute: executeEvent, isRunning: isQuickActionRunning } =
		useQuickAction({
			appId: id,
			executeEvent:
				executionService?.executeEvent ??
				backend.eventState.executeEvent.bind(backend.eventState),
			streamState: false,
			onError: (error) => {
				console.warn("Failed to execute quick action", error);
				toastError(
					t("failedToExecuteBoard", "Failed to execute board"),
					<PlayCircleIcon className="w-4 h-4" />,
				);
			},
		});

	return (
		<ConfigShell
			appId={id}
			app={app.data}
			metadata={metadata.data}
			metadataLoading={metadata.isFetching}
			items={visibleNavItems}
			visibility={visibility}
			useAppHref={useAppHref}
			edgeSwipe={isIosTauri}
			markedSections={hasActivePublicationRequest ? PUBLISHING_MARK : undefined}
			onVisibilityChanged={unlockSection}
			quickActions={
				<QuickActionsMenu
					events={events.data ?? []}
					isRunning={isQuickActionRunning}
					onRun={(event) => void executeEvent(event)}
				/>
			}
			banner={
				hasActivePublicationRequest &&
				!currentRoute?.includes("/publication") &&
				id ? (
					<AppPublicationBanner
						requests={publicationRequests.data ?? []}
						onNavigate={() => {
							router.push(configHref(CONFIG_ROUTES.publishing, id));
						}}
					/>
				) : undefined
			}
		>
			{children}
		</ConfigShell>
	);
}
