"use client";

import {
	useClientHref,
	useClientRouter,
} from "@flow-like/flow-like-ui/lib/client-navigation";
import { isScriptNavigationUrl } from "@flow-like/flow-like-ui/lib/navigation-url";
import { clearPageSurfaceCache } from "@flow-like/flow-like-ui/lib/page-surface-cache";

import {
	CrashReportDialog,
	IBitTypes,
	type SpotlightItem,
	SpotlightProvider,
	type SpotlightTheme,
	clearStoredPat,
	handleUpgradeRequiredError,
	nowSystemTime,
	useBackend,
	useDeveloperMode,
	useFeatures,
	useInvalidateInvoke,
	useInvoke,
	useSpotlightStore,
} from "@flow-like/flow-like-ui";
import type { ISettingsProfile } from "@flow-like/flow-like-ui/types";
import { i18n as i18next, useTranslation } from "@flow-like/locales";
import { createId } from "@paralleldrive/cuid2";
import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useLiveQuery } from "dexie-react-hooks";
import {
	Bell,
	BookOpen,
	Bookmark,
	BookmarkMinus,
	BookmarkPlus,
	CircleUser,
	Download,
	LogIn,
	LogOut,
	Package,
	Plug,
	Radio,
	RefreshCw,
	Server,
	UserCog,
	Users,
	Workflow,
} from "lucide-react";
import { useTheme } from "next-themes";
import { usePathname, useSearchParams } from "next/navigation";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useAuth } from "react-oidc-context";
import { toast } from "sonner";
import { type IShortcut, appsDB } from "../lib/apps-db";
import {
	getBackgroundHostingPlatform,
	isMobileDevice,
	isTauriRuntime,
} from "../lib/platform";
import {
	type ITelemetrySettings,
	getTelemetrySettings,
	isCrashReportingEnabled,
	onTelemetrySettingsChange,
} from "../lib/telemetry-settings";
import { useGlobalPaletteHotkeyItems } from "./global-palette-hotkey";
import { useTauriInvoke } from "./useInvoke";

interface SpotlightWrapperProps {
	children: React.ReactNode;
}

const DEV_ONLY_PATHS = [
	"/developer",
	"/store/packages",
	"/library/config/flows",
	"/library/config/events",
	"/library/config/explore",
	"/flow",
	"/settings/statistics",
	"/settings/sinks",
	"/account/pat",
];

const DOCS_URL = "https://docs.flow-like.com";

function isDevOnlyPath(path: string): boolean {
	return DEV_ONLY_PATHS.some(
		(prefix) =>
			path === prefix ||
			path.startsWith(`${prefix}?`) ||
			path.startsWith(`${prefix}/`),
	);
}

const isDesktopRuntime = () => isTauriRuntime() && !isMobileDevice();

function useOpenInNewWindow() {
	const clientHref = useClientHref();
	return useMemo(() => {
		if (!isDesktopRuntime()) return undefined;
		return (href: string) => {
			const webview = new WebviewWindow(`window-${createId()}`, {
				url: clientHref(href),
				title: "Flow-Like",
				focus: true,
				resizable: true,
				maximized: true,
			});
			webview.once("tauri://error", (event) => {
				console.error("Failed to open a new window:", event);
			});
		};
	}, [clientHref]);
}

const BRAND_TITLE_SUFFIX = /\s*[|·–—-]\s*Flow-Like\b.*$/;

export function SpotlightWrapper({ children }: SpotlightWrapperProps) {
	const { t } = useTranslation("common");
	const router = useClientRouter();
	const pathname = usePathname();
	const searchParams = useSearchParams();
	const { setTheme, theme } = useTheme();
	const auth = useAuth();
	const backend = useBackend();
	const features = useFeatures();
	const { developerMode } = useDeveloperMode();
	const invalidate = useInvalidateInvoke();
	const openInNewWindow = useOpenInNewWindow();
	const hotkeyItems = useGlobalPaletteHotkeyItems();
	const [crashReportOpen, setCrashReportOpen] = useState(false);
	const [hostingAvailable, setHostingAvailable] = useState(false);
	const [localMcpAvailable, setLocalMcpAvailable] = useState(false);
	const [desktopRuntime, setDesktopRuntime] = useState(false);
	const [telemetrySettings, setTelemetrySettings] = useState<
		ITelemetrySettings | undefined
	>();

	useEffect(() => {
		const platform = getBackgroundHostingPlatform();
		setHostingAvailable(platform !== null);
		setLocalMcpAvailable(platform === "desktop");
		setDesktopRuntime(isDesktopRuntime());
	}, []);

	useEffect(() => {
		getTelemetrySettings()
			.then(setTelemetrySettings)
			.catch(() => undefined);
		return onTelemetrySettingsChange(setTelemetrySettings);
	}, []);

	const crashReportingEnabled =
		features.data?.telemetry === true &&
		isCrashReportingEnabled(telemetrySettings);

	const currentProfile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);

	const profiles = useTauriInvoke<Record<string, ISettingsProfile>>(
		"get_profiles",
		{},
	);

	const appMetadata = useInvoke(backend.appState.getApps, backend.appState, []);

	const openBoards = useInvoke(
		backend.boardState.getOpenBoards,
		backend.boardState,
		[],
	);

	const shortcuts = useLiveQuery(async () => {
		if (!currentProfile.data?.hub_profile.id) return [];
		return await appsDB.shortcuts
			.where("profileId")
			.equals(currentProfile.data.hub_profile.id)
			.sortBy("order");
	}, [currentProfile.data?.hub_profile.id]);

	const fullPath = useMemo(() => {
		const query = searchParams.toString();
		return query ? `${pathname}?${query}` : pathname;
	}, [pathname, searchParams]);

	const isCurrentPageShortcut = useMemo(
		() =>
			shortcuts?.some((s) => s.path === fullPath || s.path === pathname) ??
			false,
		[shortcuts, fullPath, pathname],
	);

	const syncProfileShortcuts = useCallback(async () => {
		if (!currentProfile.data?.hub_profile.id) return;

		try {
			const nextShortcuts = await appsDB.shortcuts
				.where("profileId")
				.equals(currentProfile.data.hub_profile.id)
				.sortBy("order");
			await backend.userState.updateProfileShortcuts(
				currentProfile.data,
				nextShortcuts,
			);
		} catch (error) {
			console.warn("Failed to sync shortcuts:", error);
		}
	}, [backend.userState, currentProfile.data]);

	const appFilter = useMemo(() => {
		if (!currentProfile.data) return undefined;
		const profileAppIds = new Set(
			(currentProfile.data.hub_profile.apps ?? []).map((app) => app.app_id),
		);
		return (appId: string) => profileAppIds.has(appId);
	}, [currentProfile.data]);

	const openBoardItems = useMemo<SpotlightItem[]>(() => {
		if (!openBoards.data || !developerMode) return [];

		return openBoards.data.map(([appId, boardId, boardName]) => {
			const href = `/flow?${new URLSearchParams({ id: boardId, app: appId })}`;
			return {
				id: `board:${appId}:${boardId}`,
				type: "dynamic" as const,
				kind: "board" as const,
				label: boardName,
				context: t("palette.openBoard", "Open on this computer"),
				icon: Workflow,
				group: "open-flows",
				keywords: ["flow", "board"],
				href,
				searchOnly: true,
				action: () => router.push(href),
			};
		});
	}, [openBoards.data, router, developerMode, t]);

	const handleNavigate = useCallback(
		(path: string) => {
			router.push(path);
		},
		[router],
	);

	const handleToggleTheme = useCallback(
		(next: SpotlightTheme) => {
			setTheme(next);
		},
		[setTheme],
	);

	const handleOpenDocs = useCallback(() => {
		window.open(DOCS_URL, "_blank");
	}, []);

	const handleProfileChange = useCallback(
		async (profileId: string) => {
			try {
				await invoke("set_current_profile", { profileId });
				await Promise.allSettled([
					invalidate(backend.userState.getProfile, []),
					invalidate(backend.userState.getSettingsProfile, []),
					invalidate(backend.appState.getApps, []),
					invalidate(backend.bitState.searchBits, [
						{
							bit_types: [
								IBitTypes.Llm,
								IBitTypes.Vlm,
								IBitTypes.SystemOne,
								IBitTypes.Forecasting,
								IBitTypes.Tts,
								IBitTypes.Stt,
								IBitTypes.Embedding,
								IBitTypes.ImageEmbedding,
							],
						},
					]),
					invalidate(backend.bitState.searchBits, [
						{
							bit_types: [IBitTypes.Template],
						},
					]),
					profiles.refetch(),
					currentProfile.refetch(),
				]);
				toast.success(t("palette.profile.switched", "Switched profile"));
			} catch (error) {
				console.error("Failed to switch profile:", error);
				toast.error(
					t("palette.profile.switchFailed", "The profile was not switched"),
				);
			}
		},
		[invalidate, backend, profiles, currentProfile, t],
	);

	const handleReportBug = useCallback(() => {
		setCrashReportOpen(true);
	}, []);

	const handleAddShortcut = useCallback(async () => {
		if (!currentProfile.data?.hub_profile.id) {
			toast.error(t("palette.shortcut.noProfile", "No profile selected"));
			return;
		}

		const existingShortcuts = await appsDB.shortcuts
			.where("profileId")
			.equals(currentProfile.data.hub_profile.id)
			.toArray();

		const pageTitle =
			document.title.replace(BRAND_TITLE_SUFFIX, "").trim() ||
			t("palette.shortcut.currentPage", "Current page");

		const appId =
			searchParams.get("app") ||
			(pathname === "/flow" ? null : searchParams.get("id"));

		let icon: string | undefined;
		if (appId && appMetadata.data) {
			const appData = appMetadata.data.find(([app]) => app.id === appId);
			icon = appData?.[1]?.icon || appData?.[1]?.preview_media?.[0]?.toString();
		}

		const newShortcut: IShortcut = {
			id: crypto.randomUUID(),
			profileId: currentProfile.data.hub_profile.id,
			label: pageTitle,
			path: fullPath,
			appId: appId || undefined,
			icon,
			order: existingShortcuts.length,
			createdAt: new Date().toISOString(),
		};

		const existingShortcut = existingShortcuts.find(
			(shortcut) => shortcut.path === fullPath,
		);
		if (existingShortcut) {
			await appsDB.shortcuts.update(existingShortcut.id, {
				label: pageTitle,
				appId: appId || undefined,
				icon,
			});
		} else {
			await appsDB.shortcuts.add(newShortcut);
		}
		await syncProfileShortcuts();
		toast.success(t("palette.shortcut.added", "Page added to shortcuts"));
	}, [
		currentProfile.data?.hub_profile.id,
		pathname,
		searchParams,
		fullPath,
		appMetadata.data,
		syncProfileShortcuts,
		t,
	]);

	const handleRemoveShortcut = useCallback(async () => {
		if (!shortcuts) return;
		const shortcut = shortcuts.find(
			(s) => s.path === fullPath || s.path === pathname,
		);
		if (shortcut) {
			await appsDB.shortcuts.delete(shortcut.id);
			await syncProfileShortcuts();
			toast.success(
				t("palette.shortcut.removed", "Page removed from shortcuts"),
			);
		}
	}, [shortcuts, fullPath, pathname, syncProfileShortcuts, t]);

	const desktopItems = useMemo<SpotlightItem[]>(() => {
		if (!desktopRuntime) return [];
		return [
			{
				id: "desktop-check-updates",
				type: "action",
				kind: "command",
				label: t("palette.desktop.checkUpdates", "Check for updates"),
				description: t(
					"palette.desktop.checkUpdatesHint",
					"Looks for a newer Flow-Like and offers to install it",
				),
				icon: Download,
				group: "app",
				keywords: ["update", "upgrade", "version", "release", "install"],
				action: () => emit("tray:update-requested"),
			},
			{
				id: "desktop-reload",
				type: "action",
				kind: "command",
				label: t("palette.desktop.reload", "Reload the window"),
				icon: RefreshCw,
				group: "app",
				keywords: ["reload", "refresh", "restart"],
				action: () => window.location.reload(),
			},
		];
	}, [desktopRuntime, t]);

	const profileItem = useMemo<SpotlightItem | null>(() => {
		const profileValues = profiles.data ? Object.values(profiles.data) : [];
		if (profileValues.length < 2) return null;
		const currentId = currentProfile.data?.hub_profile.id;
		const options: SpotlightItem[] = profileValues.flatMap((profile) => {
			const profileId = profile.hub_profile.id;
			if (!profileId) return [];
			const name = profile.hub_profile.name ?? profileId;
			return [
				{
					id: `switch-profile-${profileId}`,
					type: "action" as const,
					kind: "option" as const,
					label: t("palette.profile.switchTo", "Switch to {{name}}", { name }),
					context:
						profileId === currentId
							? t("palette.profile.current", "Current")
							: profile.hub_profile.hub?.replaceAll("https://", "") ||
								t("palette.profile.local", "Local profile"),
					icon: Users,
					iconUrl: profile.hub_profile.icon ?? undefined,
					disabled: profileId === currentId,
					keywords: ["profile", "switch", "change", name],
					action: () => handleProfileChange(profileId),
				},
			];
		});
		return {
			id: "action-switch-profile",
			type: "action",
			kind: "command",
			label: t("palette.profile.title", "Switch profile…"),
			description: t(
				"palette.profile.description",
				"Each profile has its own apps, models and hub",
			),
			icon: Users,
			group: "profiles",
			keywords: ["profile", "switch", "change", "workspace"],
			action: () => {},
			subItems: options.filter((option) => !option.disabled),
			scope: {
				type: "items",
				id: "profiles",
				label: t("palette.profile.scope", "Profiles"),
				icon: Users,
				items: options,
			},
		};
	}, [profiles.data, currentProfile.data, handleProfileChange, t]);

	const additionalItems = useMemo<SpotlightItem[]>(() => {
		const items: SpotlightItem[] = [
			...openBoardItems,
			...desktopItems,
			...hotkeyItems,
		];
		if (profileItem) items.push(profileItem);

		if (hostingAvailable) {
			items.push({
				id: "nav-background-hosting",
				type: "navigation",
				kind: "setting",
				label: t("backgroundHosting", "Background hosting"),
				description: t(
					"backgroundHostingSettingsDescription",
					"Keep bots and Events running on this device",
				),
				icon: Radio,
				group: "navigation",
				keywords: [
					"hosting",
					"background",
					"bots",
					"events",
					"startup",
					"login",
				],
				href: "/settings/hosting",
				action: () => router.push("/settings/hosting"),
			});
		}

		if (localMcpAvailable) {
			items.push({
				id: "nav-local-mcp",
				type: "navigation",
				kind: "setting",
				label: t("settings:mcpTitle", "Local MCP server"),
				description: t(
					"settings:mcpSettingsDescription",
					"Let coding agents build and manage Flow-Like on this computer",
				),
				icon: Plug,
				group: "navigation",
				keywords: [
					"mcp",
					"agent",
					"claude",
					"codex",
					"cursor",
					"token",
					"server",
				],
				href: "/settings/mcp",
				action: () => router.push("/settings/mcp"),
			});
		}

		items.push({
			id: "nav-devices",
			type: "navigation",
			kind: "setting",
			label: t("devices", "Devices"),
			description: t(
				"devicesOverviewDescription",
				"Manage all your devices, deployments, and certificates",
			),
			icon: Server,
			group: "navigation",
			keywords: ["devices", "fleet", "servers", "deployments", "certificates"],
			href: "/settings/devices",
			action: () => router.push("/settings/devices"),
		});

		if (isCurrentPageShortcut) {
			items.push({
				id: "action-remove-shortcut",
				type: "action",
				kind: "command",
				label: t("palette.shortcut.remove", "Remove this page from shortcuts"),
				icon: BookmarkMinus,
				group: "shortcuts",
				keywords: ["shortcut", "remove", "bookmark", "unpin"],
				action: handleRemoveShortcut,
			});
		} else {
			items.push({
				id: "action-add-shortcut",
				type: "action",
				kind: "command",
				label: t("addToShortcuts", "Add to Shortcuts"),
				description: t(
					"addThisPageToYourQuickAccessShortcuts",
					"Add this page to your quick access shortcuts",
				),
				icon: BookmarkPlus,
				group: "shortcuts",
				keywords: ["shortcut", "add", "bookmark", "pin", "save"],
				action: handleAddShortcut,
			});
		}

		if (shortcuts && shortcuts.length > 0) {
			const visibleShortcuts = developerMode
				? shortcuts
				: shortcuts.filter((shortcut) => !isDevOnlyPath(shortcut.path));
			for (const shortcut of visibleShortcuts) {
				let iconUrl = shortcut.icon;
				if (!iconUrl && shortcut.appId && appMetadata.data) {
					const appData = appMetadata.data.find(
						([app]) => app.id === shortcut.appId,
					);
					iconUrl =
						appData?.[1]?.icon || appData?.[1]?.preview_media?.[0]?.toString();
				}
				const scriptUrl = isScriptNavigationUrl(shortcut.path);
				items.push({
					id: `shortcut-${shortcut.id}`,
					type: "shortcut",
					kind: "nav",
					label: shortcut.label,
					context: t("palette.shortcut.context", "Shortcut"),
					description: shortcut.path,
					icon: Bookmark,
					iconUrl,
					group: "shortcuts",
					keywords: ["shortcut", "bookmark"],
					href: scriptUrl ? undefined : shortcut.path,
					action: () => {
						if (!scriptUrl) router.push(shortcut.path);
					},
				});
			}
		}

		if (auth.isAuthenticated) {
			items.push(
				{
					id: "action-logout",
					type: "action",
					kind: "command",
					label: t("signOut", "Sign Out"),
					description: t("signOutOfYourAccount", "Sign out of your account"),
					icon: LogOut,
					group: "account",
					keywords: ["logout", t("signOut2", "sign out"), "account", "exit"],
					action: () =>
						clearPageSurfaceCache().then(() => {
							clearStoredPat();
							return auth.signoutRedirect();
						}),
				},
				{
					id: "nav-account",
					type: "navigation",
					kind: "setting",
					label: t("accountSettings", "Account Settings"),
					description: t(
						"manageYourAccountSettings",
						"Manage your account settings",
					),
					icon: CircleUser,
					group: "navigation",
					keywords: ["account", "profile", "user", "settings"],
					href: "/account",
					action: () => router.push("/account"),
				},
				{
					id: "nav-notifications",
					type: "navigation",
					kind: "nav",
					label: t("notifications", "Notifications"),
					description: t("viewYourNotifications", "View your notifications"),
					icon: Bell,
					group: "navigation",
					keywords: ["notifications", "alerts", "messages", "invites"],
					href: "/notifications",
					action: () => router.push("/notifications"),
				},
			);
		} else {
			items.push({
				id: "action-login",
				type: "action",
				kind: "command",
				label: t("signIn", "Sign In"),
				description: t("signInToYourAccount", "Sign in to your account"),
				icon: LogIn,
				group: "account",
				keywords: ["login", t("signIn2", "sign in"), "account", "authenticate"],
				action: () => auth.signinRedirect(),
			});
		}

		items.push({
			id: "nav-profile-settings",
			type: "navigation",
			kind: "setting",
			label: t("profileSettings", "Profile Settings"),
			description: t(
				"editYourProfileConfiguration",
				"Edit your profile configuration",
			),
			icon: UserCog,
			group: "navigation",
			keywords: ["profile", "settings", "configuration", "preferences"],
			href: "/settings/profiles",
			action: () => router.push("/settings/profiles"),
		});

		if (developerMode) {
			items.push({
				id: "nav-my-packages",
				type: "navigation",
				kind: "nav",
				label: t("myPackages", "My packages"),
				description: t(
					"packagesYouBuildOrMaintain",
					"Packages you build or maintain",
				),
				icon: Package,
				group: "navigation",
				keywords: ["packages", "mine", "developer", "wasm", "nodes", "publish"],
				href: "/store/packages?tab=mine",
				action: () => router.push("/store/packages?tab=mine"),
			});
		}

		items.push(
			{
				id: "docs-quick-start",
				type: "action",
				kind: "doc",
				label: t("quickStartGuide", "Quick Start Guide"),
				description: t("getStartedWithFlowlike", "Get started with Flow-Like"),
				icon: BookOpen,
				group: "actions",
				keywords: ["docs", "quick start", "guide", "tutorial", "begin"],
				action: () => {
					window.open(`${DOCS_URL}/start/quickstart`, "_blank");
				},
			},
			{
				id: "docs-concepts",
				type: "action",
				kind: "doc",
				label: t("coreConcepts", "Core Concepts"),
				description: t(
					"learnAboutFlowsNodesAndMore",
					"Learn about flows, nodes, and more",
				),
				icon: BookOpen,
				group: "actions",
				keywords: ["docs", "concepts", "flows", "nodes", "learn"],
				action: () => {
					window.open(`${DOCS_URL}/concepts`, "_blank");
				},
			},
		);

		return items;
	}, [
		openBoardItems,
		desktopItems,
		hotkeyItems,
		profileItem,
		hostingAvailable,
		localMcpAvailable,
		auth,
		router,
		isCurrentPageShortcut,
		handleAddShortcut,
		handleRemoveShortcut,
		shortcuts,
		appMetadata.data,
		developerMode,
		t,
	]);

	const handleQuickCreateProject = useCallback(
		async (
			name: string,
			isOffline: boolean,
		): Promise<{ appId: string; boardId: string } | null> => {
			try {
				const meta = {
					name,
					description: i18next.t(
						"quickcreatedProjectName",
						"Quick-created project: {{name}}",
						{ name },
					),
					tags: [],
					use_case: "",
					created_at: nowSystemTime(),
					updated_at: nowSystemTime(),
					preview_media: [],
				};

				const app = await backend.appState.createApp(
					meta,
					[],
					!isOffline,
					undefined,
				);

				if (currentProfile.data) {
					await backend.userState.updateProfileApp(
						currentProfile.data,
						{
							app_id: app.id,
							favorite: false,
							pinned: false,
						},
						"Upsert",
					);
				}

				const boards = await backend.boardState.getBoardSummaries(app.id);
				const boardId = boards?.[0]?.id || "";

				toast.success(
					t("palette.newApp.created", "Created “{{name}}”", { name }),
				);

				if (boardId) {
					router.push(
						`/flow?${new URLSearchParams({ id: boardId, app: app.id })}`,
					);
				}

				return { appId: app.id, boardId };
			} catch (error) {
				console.error("Failed to create project:", error);
				if (handleUpgradeRequiredError(error, "project-limit")) {
					useSpotlightStore.getState().close();
				} else {
					toast.error(
						error instanceof Error
							? error.message
							: t("failedToCreateProject", "Failed to create project"),
					);
				}
				return null;
			}
		},
		[backend, currentProfile.data, router, t],
	);

	return (
		<SpotlightProvider
			navigate={handleNavigate}
			pathname={pathname}
			searchParams={searchParams.toString()}
			onToggleTheme={handleToggleTheme}
			currentTheme={theme}
			onOpenDocs={handleOpenDocs}
			onReportBug={handleReportBug}
			additionalStaticItems={additionalItems}
			onQuickCreateProject={handleQuickCreateProject}
			openInNewWindow={openInNewWindow}
			appFilter={appFilter}
		>
			{children}
			<CrashReportDialog
				open={crashReportOpen}
				onOpenChange={setCrashReportOpen}
				reportingEnabled={crashReportingEnabled}
			/>
		</SpotlightProvider>
	);
}
