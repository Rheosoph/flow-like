"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery } from "@tanstack/react-query";
import {
	BookOpen,
	Bug,
	Code,
	Compass,
	GraduationCap,
	Home,
	Keyboard,
	LayoutGrid,
	Library,
	type LucideIcon,
	MessageCircle,
	Monitor,
	Moon,
	Network,
	Package,
	Palette,
	Play,
	Plus,
	Settings,
	Sparkles,
	Sun,
	Trash2,
	Wifi,
	WifiOff,
} from "lucide-react";
import type * as React from "react";
import { useEffect, useMemo } from "react";
import { useDeveloperMode } from "../../hooks/use-developer-mode";
import {
	useSpotlightKeyboard,
	useSpotlightStaticItems,
} from "../../hooks/use-spotlight";
import { formatChord } from "../../lib/spotlight/chords";
import { useBackend } from "../../state/backend-state";
import { ASSISTANT_BOT_ID } from "../../state/global-chat/global-chat-bots";
import {
	SPOTLIGHT_NEW_APP_ITEM,
	type SpotlightGroup,
	type SpotlightItem,
	useSpotlightStore,
} from "../../state/spotlight-state";
import {
	BOTS_ROUTE,
	CHAT_PAGE_ROUTE,
	parseDockSelection,
} from "../bots-tab/dock-selection";
import { SpotlightDialog } from "./spotlight-dialog";
import { BotFaceIcon, appScope, botScope } from "./spotlight-sources";
import { type AskBot, useAskBots } from "./use-ask-bots";

const ROUTE_SURFACE = "route";
const APP_CONTEXT_GROUP = "app-context";
const BOT_CONTEXT_GROUP = "bot-context";

export type SpotlightTheme = "light" | "dark" | "system";

export interface SpotlightProviderProps {
	children: React.ReactNode;
	navigate: (path: string) => void;
	/** The route in front, for its commands and for what a question is about. */
	pathname?: string;
	searchParams?: string;
	onCreateProject?: () => void;
	onQuickCreateProject?: (
		name: string,
		isOffline: boolean,
	) => Promise<{ appId: string; boardId: string } | null>;
	/** False where every app is online, e.g. the web app. */
	offlineApps?: boolean;
	onToggleTheme?: (theme: SpotlightTheme) => void;
	currentTheme?: string;
	onOpenDocs?: () => void;
	onReportBug?: () => void;
	additionalStaticItems?: SpotlightItem[];
	openInNewWindow?: (href: string) => void;
	linkFor?: (href: string) => string | null;
	appFilter?: (appId: string) => boolean;
	className?: string;
}

function usePaletteGroups() {
	const { t } = useTranslation();
	const groups = useMemo<SpotlightGroup[]>(
		() => [
			{ id: "shortcuts", label: t("palette.group.shortcuts", "Shortcuts") },
			{ id: "actions", label: t("palette.group.actions", "Commands") },
			{ id: "app", label: t("palette.group.app", "This app") },
			{ id: "profiles", label: t("palette.group.profiles", "Profiles") },
			{ id: "navigation", label: t("palette.group.navigation", "Go to") },
			{ id: "account", label: t("palette.group.account", "Account") },
		],
		[t],
	);
	useEffect(() => {
		const store = useSpotlightStore.getState();
		for (const group of groups) store.registerGroup(group);
	}, [groups]);
}

function navItem(
	id: string,
	label: string,
	href: string,
	icon: LucideIcon,
	keywords: string[],
	navigate: (path: string) => void,
	description?: string,
): SpotlightItem {
	return {
		id,
		type: "navigation",
		kind: "nav",
		label,
		description,
		icon,
		keywords,
		group: "navigation",
		href,
		action: () => navigate(href),
	};
}

/** Every item with a chord, listed with it; computed when the list opens. */
function shortcutItems(paletteKeys: SpotlightItem[]): SpotlightItem[] {
	const all = useSpotlightStore.getState().getAllItems();
	const seen = new Set<string>();
	const withChords = all.filter((item) => {
		if (!item.shortcut || seen.has(item.id)) return false;
		seen.add(item.id);
		return true;
	});
	return [...withChords, ...paletteKeys];
}

function useRouteContext(
	pathname: string | undefined,
	searchParams: string | undefined,
	navigate: (path: string) => void,
) {
	const { t } = useTranslation();
	const backend = useBackend();
	const isOpen = useSpotlightStore((state) => state.isOpen);
	const appId = useMemo(() => {
		if (!pathname) return undefined;
		const params = new URLSearchParams(searchParams ?? "");
		if (pathname.startsWith("/library/config") || pathname === "/use")
			return params.get("id") ?? undefined;
		if (pathname === "/flow") return params.get("app") ?? undefined;
		return undefined;
	}, [pathname, searchParams]);
	const apps = useQuery({
		queryKey: ["spotlight", "apps"],
		queryFn: () => backend.appState.getApps(),
		enabled: Boolean(appId) && isOpen,
		staleTime: 30_000,
	});
	const entry = appId
		? apps.data?.find(([app]) => app.id === appId)
		: undefined;
	const name = entry ? entry[1]?.name?.trim() || entry[0].id : undefined;
	const iconUrl = entry?.[1]?.icon ?? undefined;

	useEffect(() => {
		const store = useSpotlightStore.getState();
		if (!appId || !name) {
			store.unregisterSurface(ROUTE_SURFACE);
			return;
		}
		store.registerSurface(ROUTE_SURFACE, {
			pointedAt: { kind: "app", app_id: appId, label: name },
			appId,
			rank: 1,
		});
		return () => useSpotlightStore.getState().unregisterSurface(ROUTE_SURFACE);
	}, [appId, name]);

	const onBoard = pathname === "/flow";
	useEffect(() => {
		const store = useSpotlightStore.getState();
		if (!appId || !name || onBoard) {
			store.unregisterDynamicItems(APP_CONTEXT_GROUP);
			store.unregisterGroup(APP_CONTEXT_GROUP);
			return;
		}
		const scope = appScope(appId, name, iconUrl);
		const items: SpotlightItem[] = [
			{
				id: `app-context:${appId}:inside`,
				type: "action",
				kind: "app",
				label: t("palette.context.everything", "Everything in {{app}}", {
					app: name,
				}),
				description: t(
					"palette.context.everythingHint",
					"Its boards, pages, tables, events and settings",
				),
				iconUrl,
				icon: LayoutGrid,
				group: APP_CONTEXT_GROUP,
				action: () => {},
				scope,
			},
			{
				id: `app-context:${appId}:use`,
				type: "action",
				kind: "command",
				label: t("palette.action.useApp", "Use the app"),
				icon: Play,
				group: APP_CONTEXT_GROUP,
				href: `/use?${new URLSearchParams({ id: appId })}`,
				action: () => navigate(`/use?${new URLSearchParams({ id: appId })}`),
			},
		];
		store.registerGroup({
			id: APP_CONTEXT_GROUP,
			label: t("palette.context.thisApp", "This app · {{app}}", { app: name }),
			context: true,
			priority: 5,
		});
		store.registerDynamicItems(APP_CONTEXT_GROUP, items);
		return () => {
			const current = useSpotlightStore.getState();
			current.unregisterDynamicItems(APP_CONTEXT_GROUP);
			current.unregisterGroup(APP_CONTEXT_GROUP);
		};
	}, [appId, name, iconUrl, onBoard, navigate, t]);
}

function selectedAskBot(
	pathname: string | undefined,
	searchParams: string | undefined,
	bots: readonly AskBot[],
): AskBot | undefined {
	if (pathname?.replace(/\/$/, "") !== CHAT_PAGE_ROUTE) return undefined;
	const selection = parseDockSelection(new URLSearchParams(searchParams ?? ""));
	if (selection.type === "conversation") return undefined;
	if (selection.type === "system")
		return bots.find((bot) =>
			selection.system === "flux"
				? bot.chatBotId === null
				: bot.key === ASSISTANT_BOT_ID,
		);
	return bots.find(
		(bot) => bot.key === selection.botId || bot.bot?.id === selection.botId,
	);
}

function useBotRouteContext(
	pathname: string | undefined,
	searchParams: string | undefined,
) {
	const { t } = useTranslation();
	const bots = useAskBots();
	const bot = useMemo(
		() => selectedAskBot(pathname, searchParams, bots),
		[pathname, searchParams, bots],
	);

	useEffect(() => {
		const store = useSpotlightStore.getState();
		if (!bot) {
			store.unregisterDynamicItems(BOT_CONTEXT_GROUP);
			store.unregisterGroup(BOT_CONTEXT_GROUP);
			return;
		}
		const items: SpotlightItem[] = [
			{
				id: `bot-context:${bot.key}:inside`,
				type: "action",
				kind: "bot",
				label: t("palette.context.aboutBot", "Everything about {{bot}}", {
					bot: bot.name,
				}),
				description: t(
					"palette.context.aboutBotHint",
					"Its panels, and a chat next to your work",
				),
				avatar: <BotFaceIcon bot={bot} />,
				group: BOT_CONTEXT_GROUP,
				action: () => {},
				scope: botScope(bot),
			},
			{
				id: `bot-context:${bot.key}:ask`,
				type: "action",
				kind: "command",
				label: t("palette.ask.row", "Ask {{name}}", { name: bot.name }),
				icon: MessageCircle,
				group: BOT_CONTEXT_GROUP,
				keepOpen: true,
				action: () => {
					const current = useSpotlightStore.getState();
					current.setAskBot(bot.key);
					current.setQuery("");
					current.setChip("ask");
				},
			},
		];
		store.registerGroup({
			id: BOT_CONTEXT_GROUP,
			label: t("palette.context.thisBot", "This bot · {{bot}}", {
				bot: bot.name,
			}),
			context: true,
			priority: 5,
		});
		store.registerDynamicItems(BOT_CONTEXT_GROUP, items);
		return () => {
			const current = useSpotlightStore.getState();
			current.unregisterDynamicItems(BOT_CONTEXT_GROUP);
			current.unregisterGroup(BOT_CONTEXT_GROUP);
		};
	}, [bot, t]);
}

export function SpotlightProvider({
	children,
	navigate,
	pathname,
	searchParams,
	onCreateProject,
	onQuickCreateProject,
	offlineApps = true,
	onToggleTheme,
	currentTheme,
	onOpenDocs,
	onReportBug,
	additionalStaticItems,
	openInNewWindow,
	linkFor,
	appFilter,
	className,
}: Readonly<SpotlightProviderProps>) {
	const { t } = useTranslation();
	useSpotlightKeyboard();
	usePaletteGroups();
	useRouteContext(pathname, searchParams, navigate);
	useBotRouteContext(pathname, searchParams);
	const { developerMode, setDeveloperMode } = useDeveloperMode();

	const staticItems = useMemo<SpotlightItem[]>(() => {
		const items: SpotlightItem[] = [
			navItem(
				"nav-home",
				t("palette.nav.home", "Home"),
				"/",
				Home,
				["home", "start", "dashboard"],
				navigate,
			),
			navItem(
				"nav-bots",
				t("bots:chats.orgChart", "Org chart"),
				BOTS_ROUTE,
				Network,
				["bots", "org", "team", "crew", "hierarchy"],
				navigate,
			),
			navItem(
				"nav-library",
				t("palette.nav.library", "My apps"),
				"/library",
				Library,
				["library", "projects", "apps", "my"],
				navigate,
			),
			navItem(
				"nav-explore-apps",
				t("palette.nav.explore", "Explore"),
				"/store/explore",
				Compass,
				["explore", "apps", "store", "marketplace", "discover"],
				navigate,
			),
			navItem(
				"nav-ai-models",
				t("palette.nav.models", "AI models"),
				"/settings/ai",
				Sparkles,
				["ai", "models", "embeddings", "llm"],
				navigate,
			),
			navItem(
				"nav-learn",
				t("palette.nav.learn", "University"),
				"/learn",
				GraduationCap,
				["learn", "university", "course", "lessons", "tutorial"],
				navigate,
			),
			navItem(
				"nav-settings",
				t("palette.nav.settings", "Settings"),
				"/settings",
				Settings,
				["settings", "preferences", "config"],
				navigate,
			),
		];
		if (developerMode)
			items.push(
				navItem(
					"nav-explore-packages",
					t("palette.nav.packages", "Package registry"),
					"/store/packages",
					Package,
					["packages", "registry", "wasm", "nodes", "install"],
					navigate,
					t(
						"palette.nav.packagesHint",
						"Discover and install WASM node packages",
					),
				),
			);

		if (onQuickCreateProject) {
			const create = (offline: boolean) => async (name: string) =>
				(await onQuickCreateProject(name, offline)) !== null;
			items.push({
				id: SPOTLIGHT_NEW_APP_ITEM,
				type: "action",
				kind: "command",
				label: t("palette.newApp.title", "New app…"),
				description: t(
					"palette.newApp.description",
					"Type a name and the app opens with its first board.",
				),
				icon: Plus,
				group: "actions",
				keywords: ["create", "new", "project", "app", "quick"],
				action: () => {},
				scope: {
					type: "prompt",
					id: "new-app",
					label: t("palette.newApp.scope", "New app"),
					icon: Plus,
					placeholder: t("palette.newApp.placeholder", "Name of the app"),
					hint: offlineApps
						? t(
								"palette.newApp.hint",
								"Offline apps stay on this device; online apps sync and can be shared.",
							)
						: undefined,
					actions: offlineApps
						? [
								{
									id: "offline",
									icon: WifiOff,
									label: (name) =>
										t(
											"palette.newApp.offline",
											"Create offline app “{{name}}”",
											{ name },
										),
									run: create(true),
								},
								{
									id: "online",
									icon: Wifi,
									label: (name) =>
										t("palette.newApp.online", "Create online app “{{name}}”", {
											name,
										}),
									run: create(false),
								},
							]
						: [
								{
									id: "online",
									icon: Plus,
									label: (name) =>
										t("palette.newApp.create", "Create app “{{name}}”", {
											name,
										}),
									run: create(false),
								},
							],
				},
			});
		}
		if (onCreateProject)
			items.push({
				id: "action-create-project",
				type: "action",
				kind: "command",
				label: t("palette.newApp.full", "New app with all options"),
				description: t(
					"palette.newApp.fullHint",
					"Pick a template, visibility and more",
				),
				icon: Plus,
				group: "actions",
				keywords: ["create", "new", "project", "app", "template"],
				action: onCreateProject,
			});

		if (onToggleTheme) {
			const option = (
				theme: SpotlightTheme,
				label: string,
				icon: LucideIcon,
			): SpotlightItem => ({
				id: `theme:${theme}`,
				type: "action",
				kind: "option",
				label,
				context:
					currentTheme === theme
						? t("palette.theme.current", "Current")
						: undefined,
				icon,
				action: () => onToggleTheme(theme),
			});
			items.push({
				id: "action-theme",
				type: "action",
				kind: "command",
				label: t("palette.theme.title", "Theme…"),
				icon: Palette,
				group: "actions",
				keywords: ["theme", "dark", "light", "system", "appearance", "mode"],
				action: () => {},
				scope: {
					type: "items",
					id: "theme",
					label: t("palette.theme.scope", "Theme"),
					icon: Palette,
					items: [
						option("light", t("palette.theme.light", "Light"), Sun),
						option("dark", t("palette.theme.dark", "Dark"), Moon),
						option(
							"system",
							t("palette.theme.system", "Same as the system"),
							Monitor,
						),
					],
				},
			});
		}

		const paletteKeys: SpotlightItem[] = [
			["mod+k", t("palette.keys.open", "Open or close the palette")],
			["mod+enter", t("palette.keys.ask", "Ask the bot")],
			["mod+k", t("palette.keys.actions", "Actions of the selected row")],
			["tab", t("palette.keys.filter", "Next filter")],
			["backspace", t("palette.keys.back", "Back out of a list")],
		].map(([chord, label], index) => ({
			id: `palette-key:${index}`,
			type: "action",
			kind: "option",
			label,
			context: t("palette.keys.context", "Palette"),
			shortcut: formatChord(chord),
			icon: Keyboard,
			keepOpen: true,
			action: () => {},
		}));
		items.push({
			id: "action-shortcuts",
			type: "action",
			kind: "command",
			label: t("palette.shortcuts.title", "Keyboard shortcuts"),
			description: t(
				"palette.shortcuts.description",
				"Every command with a shortcut, on this page and everywhere",
			),
			icon: Keyboard,
			group: "actions",
			keywords: ["keyboard", "shortcuts", "hotkeys", "keys", "cheat sheet"],
			action: () => {},
			scope: {
				type: "items",
				id: "shortcuts",
				label: t("palette.shortcuts.scope", "Keyboard shortcuts"),
				icon: Keyboard,
				items: () => shortcutItems(paletteKeys),
			},
		});

		items.push({
			id: "action-developer-mode",
			type: "action",
			kind: "command",
			label: developerMode
				? t("palette.devMode.off", "Turn off developer mode")
				: t("palette.devMode.on", "Turn on developer mode"),
			description: t(
				"palette.devMode.description",
				"Shows boards, events, packages and other builder tools",
			),
			icon: Code,
			group: "actions",
			keywords: ["developer", "dev mode", "builder", "advanced"],
			action: () => setDeveloperMode(!developerMode),
		});

		if (onOpenDocs)
			items.push({
				id: "action-docs",
				type: "action",
				kind: "doc",
				label: t("palette.docs.title", "Documentation"),
				description: t(
					"palette.docs.description",
					"Guides and reference, in the browser",
				),
				icon: BookOpen,
				group: "actions",
				keywords: ["docs", "documentation", "help", "guide", "manual"],
				action: onOpenDocs,
			});
		if (onReportBug)
			items.push({
				id: "action-bug-report",
				type: "action",
				kind: "command",
				label: t("palette.bug.title", "Report a problem"),
				icon: Bug,
				group: "actions",
				keywords: ["bug", "report", "issue", "feedback", "problem", "crash"],
				action: onReportBug,
			});
		items.push({
			id: "action-clear-recents",
			type: "action",
			kind: "command",
			label: t("palette.recents.clear", "Clear recent items"),
			description: t(
				"palette.recents.clearHint",
				"The palette forgets what you opened and how often",
			),
			icon: Trash2,
			group: "actions",
			keywords: ["recent", "history", "forget", "clear"],
			action: () => useSpotlightStore.getState().clearRecentItems(),
		});
		items.push({
			id: "action-ask",
			type: "action",
			kind: "command",
			label: t("palette.askChip.title", "Ask a bot…"),
			icon: MessageCircle,
			group: "actions",
			keywords: ["ask", "bot", "assistant", "flux", "question", "help", "ai"],
			keepOpen: true,
			action: () => {
				const store = useSpotlightStore.getState();
				store.setQuery("");
				store.setChip("ask");
			},
		});
		return [...items, ...(additionalStaticItems ?? [])];
	}, [
		t,
		navigate,
		developerMode,
		setDeveloperMode,
		onQuickCreateProject,
		offlineApps,
		onCreateProject,
		onToggleTheme,
		currentTheme,
		onOpenDocs,
		onReportBug,
		additionalStaticItems,
	]);

	useSpotlightStaticItems(staticItems);

	return (
		<>
			{children}
			<SpotlightDialog
				navigate={navigate}
				openInNewWindow={openInNewWindow}
				linkFor={linkFor}
				appFilter={appFilter}
				className={className}
			/>
		</>
	);
}
