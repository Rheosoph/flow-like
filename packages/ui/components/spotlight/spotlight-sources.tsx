"use client";

import { useTranslation } from "@flow-like/locales";
import { createId } from "@paralleldrive/cuid2";
import {
	type UseQueryResult,
	useQueries,
	useQuery,
} from "@tanstack/react-query";
import {
	Activity,
	Cable,
	CircleAlert,
	FileText,
	LayoutGrid,
	MessageCircle,
	MessagesSquare,
	PanelRight,
	Play,
	Plus,
	Store,
	Table2,
	Workflow,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { useAppPermissions } from "../../hooks/use-app-permissions";
import { useDeveloperMode } from "../../hooks/use-developer-mode";
import { inboxKeys } from "../../hooks/use-inbox";
import {
	CONFIG_ROUTES,
	buildNavigationItems,
	configHref,
	resolveNavigationItems,
} from "../../lib/config-nav";
import { logLevelFromNumber } from "../../lib/log-level";
import { RolePermissions } from "../../lib/permission/role-permission";
import type { IApp } from "../../lib/schema/app/app";
import type { IMetadata } from "../../lib/schema/bit/bit";
import { IExecutionStage, ILogLevel } from "../../lib/schema/flow/board";
import type { IBoardSummary } from "../../lib/schema/flow/board-summary";
import type { ILogMetadata } from "../../lib/schema/flow/log-metadata";
import { useBackend } from "../../state/backend-state";
import { boardHref, useBoardOpenRequest } from "../../state/board-open-request";
import {
	type SpotlightItem,
	type SpotlightScope,
	activeSurface,
	useSpotlightStore,
} from "../../state/spotlight-state";
import { botPanelTabs } from "../bots-tab/bot-panel-tabs";
import {
	BOTS_ROUTE,
	type DockSelection,
	dockSelectionQuery,
} from "../bots-tab/dock-selection";
import { BotAvatar } from "../bots/bot-avatar";
import { type AskBot, askBot, useAskBots } from "./use-ask-bots";

const STALE = 30_000;
const DEEP_APPS = 4;
const MAX_CHATS = 30;
const RUN_LIMIT = 20;
const STORE_MIN_QUERY = 3;
const STORE_DEBOUNCE = 300;

type Navigate = (href: string) => void;

const appConfigHref = (appId: string) =>
	configHref(CONFIG_ROUTES.dashboard, appId);
const sectionHref = (href: string, appId: string) =>
	`${href}?${new URLSearchParams({ id: appId })}`;

export function appScope(
	appId: string,
	name: string,
	iconUrl?: string,
): SpotlightScope {
	return {
		type: "app",
		id: `app:${appId}`,
		appId,
		label: name,
		iconUrl,
		pointedAt: { kind: "app", app_id: appId, label: name },
	};
}

export function boardScope(
	appId: string,
	boardId: string,
	name: string,
): SpotlightScope {
	return {
		type: "board",
		id: `board:${appId}:${boardId}`,
		appId,
		boardId,
		label: name,
		pointedAt: { kind: "board", app_id: appId, board_id: boardId, label: name },
	};
}

export function botScope(bot: AskBot): SpotlightScope {
	return {
		type: "bot",
		id: `bot:${bot.key}`,
		botKey: bot.key,
		label: bot.name,
	};
}

function dockSelection(bot: AskBot): DockSelection {
	if (bot.chatBotId === null) return { type: "system", system: "flux" };
	if (bot.bot?.system === "general" || bot.key === "general")
		return { type: "system", system: "general" };
	return { type: "bot", botId: bot.chatBotId };
}

export function botHref(bot: AskBot, panel?: string): string {
	const params = new URLSearchParams(
		dockSelectionQuery(dockSelection(bot), ""),
	);
	if (panel) params.set("panel", panel);
	const query = params.toString();
	return query ? `${BOTS_ROUTE}?${query}` : BOTS_ROUTE;
}

export function BotFaceIcon({
	bot,
	size = 28,
}: Readonly<{ bot: Pick<AskBot, "appearance">; size?: number }>) {
	return (
		<BotAvatar
			appearance={bot.appearance}
			size={size}
			animated={false}
			gx={0}
			gy={0}
			decorative
		/>
	);
}

function appName(app: IApp, meta: IMetadata | undefined) {
	return meta?.name?.trim() || app.id;
}

function openPage(
	navigate: Navigate,
	appId: string,
	pageId: string,
	boardId?: string | null,
) {
	if (!boardId) {
		navigate(sectionHref("/library/config/pages", appId));
		return;
	}
	useBoardOpenRequest
		.getState()
		.requestOpen({ appId, boardId, target: { kind: "page", pageId } });
	navigate(boardHref(appId, boardId));
}

function useItemBuilders(navigate: Navigate) {
	const { t } = useTranslation();
	return useMemo(() => {
		const untitled = t("palette.untitled", "Untitled");
		const app = (entry: IApp, meta: IMetadata | undefined): SpotlightItem => {
			const name = appName(entry, meta);
			const href = appConfigHref(entry.id);
			const iconUrl = meta?.icon ?? undefined;
			return {
				id: `app:${entry.id}`,
				type: "project",
				kind: "app",
				label: name,
				description: meta?.description || undefined,
				icon: LayoutGrid,
				iconUrl,
				keywords: meta?.tags,
				href,
				action: () => navigate(href),
				scope: appScope(entry.id, name, iconUrl),
				actions: [
					{
						id: "use",
						label: t("palette.action.useApp", "Use the app"),
						icon: Play,
						key: "shift",
						run: () =>
							navigate(`/use?${new URLSearchParams({ id: entry.id })}`),
					},
				],
			};
		};
		const board = (
			appId: string,
			appLabel: string,
			summary: IBoardSummary,
		): SpotlightItem => {
			const href = boardHref(appId, summary.id);
			const name = summary.name || untitled;
			return {
				id: `board:${appId}:${summary.id}`,
				type: "dynamic",
				kind: "board",
				label: name,
				context: appLabel,
				description: summary.description || undefined,
				icon: Workflow,
				href,
				meta: [
					{
						label: t("palette.meta.nodes", "Nodes"),
						value: String(summary.nodeCount),
					},
					{
						label: t("palette.meta.pages", "Pages"),
						value: String(summary.pages.length),
					},
				],
				action: () => navigate(href),
				scope: boardScope(appId, summary.id, name),
			};
		};
		const page = (
			appId: string,
			context: string,
			entry: {
				pageId: string;
				boardId?: string | null;
				name: string;
				description?: string | null;
			},
		): SpotlightItem => ({
			id: `page:${appId}:${entry.pageId}`,
			type: "dynamic",
			kind: "page",
			label: entry.name || untitled,
			context,
			description: entry.description || undefined,
			icon: FileText,
			href: entry.boardId ? boardHref(appId, entry.boardId) : undefined,
			action: () => openPage(navigate, appId, entry.pageId, entry.boardId),
		});
		const bot = (entry: AskBot): SpotlightItem => {
			const href = botHref(entry);
			return {
				id: `bot:${entry.key}`,
				type: "dynamic",
				kind: "bot",
				label: entry.name,
				description: entry.description || undefined,
				avatar: <BotFaceIcon bot={entry} />,
				href,
				action: () => navigate(href),
				scope: botScope(entry),
				actions: [
					{
						id: "chat",
						label: t("palette.action.chatNextToWork", "Chat next to your work"),
						icon: MessageCircle,
						key: "shift",
						run: () => askBot(entry, ""),
					},
				],
			};
		};
		return { app, board, page, bot, untitled };
	}, [navigate, t]);
}

/** Apps the field searches deeply: the one in front, then the ones used most. */
function deepAppIds(
	apps: readonly [IApp, IMetadata | undefined][] | undefined,
	frecency: Record<string, { count: number; lastUsed: number }>,
	surfaceAppId: string | undefined,
): string[] {
	if (!apps?.length) return [];
	const known = new Set(apps.map(([app]) => app.id));
	const usage = new Map<string, number>();
	for (const [id, entry] of Object.entries(frecency)) {
		const match = /^(?:app|board|page):([^:]+)/.exec(id);
		if (match && known.has(match[1]))
			usage.set(match[1], Math.max(usage.get(match[1]) ?? 0, entry.lastUsed));
	}
	const byUse = Array.from(usage)
		.sort((a, b) => b[1] - a[1])
		.map(([id]) => id);
	const byUpdate = [...apps]
		.sort(
			(a, b) =>
				(b[0].updated_at?.secs_since_epoch ?? 0) -
				(a[0].updated_at?.secs_since_epoch ?? 0),
		)
		.map(([app]) => app.id);
	const ordered = [
		...(surfaceAppId && known.has(surfaceAppId) ? [surfaceAppId] : []),
		...byUse,
		...byUpdate,
	];
	return Array.from(new Set(ordered)).slice(0, DEEP_APPS);
}

function useApps(enabled: boolean) {
	const backend = useBackend();
	return useQuery({
		queryKey: ["spotlight", "apps"],
		queryFn: () => backend.appState.getApps(),
		enabled,
		staleTime: STALE,
	});
}

function combineSummaries(results: UseQueryResult<IBoardSummary[]>[]) {
	return {
		data: results.map((result) => result.data),
		fetching: results.some((result) => result.isFetching),
	};
}

function useBoardSummaries(appIds: readonly string[], enabled: boolean) {
	const backend = useBackend();
	return useQueries({
		combine: combineSummaries,
		queries: appIds.map((appId) => ({
			queryKey: ["spotlight", "boards", appId],
			queryFn: () =>
				backend.boardState.getBoardSummariesSnapshot
					? backend.boardState.getBoardSummariesSnapshot(appId)
					: backend.boardState.getBoardSummaries(appId),
			enabled,
			staleTime: STALE,
		})),
	});
}

function useChats(enabled: boolean, navigate: Navigate) {
	const inbox = useBackend().inboxState;
	const { t } = useTranslation();
	const chats = useQuery({
		queryKey: inboxKeys.conversations(),
		queryFn: () => {
			if (!inbox) throw new Error("Chats need a signed-in Flow-Like account");
			return inbox.listConversations();
		},
		enabled: enabled && Boolean(inbox),
		staleTime: STALE,
	});
	return useMemo<SpotlightItem[]>(() => {
		const list = [...(chats.data ?? [])]
			.sort((a, b) => b.last_activity_at.localeCompare(a.last_activity_at))
			.slice(0, MAX_CHATS);
		return list.map((conversation) => {
			const names = conversation.members
				.map((member) => member.name?.trim())
				.filter((name): name is string => Boolean(name));
			const label =
				conversation.title?.trim() ||
				names.join(", ") ||
				t("palette.untitledChat", "Chat");
			const href = `${BOTS_ROUTE}?${new URLSearchParams({ conversation: conversation.id })}`;
			return {
				id: `chat:${conversation.id}`,
				type: "dynamic",
				kind: "chat",
				label,
				context:
					conversation.unread_count > 0
						? t("palette.unread", "{{count}} unread", {
								count: conversation.unread_count,
							})
						: undefined,
				keywords: names,
				icon: MessagesSquare,
				href,
				action: () => navigate(href),
			} satisfies SpotlightItem;
		});
	}, [chats.data, navigate, t]);
}

function useStoreSearch(query: string, enabled: boolean, navigate: Navigate) {
	const backend = useBackend();
	const { t } = useTranslation();
	const [debounced, setDebounced] = useState("");
	const trimmed = query.trim();
	useEffect(() => {
		const handle = setTimeout(() => setDebounced(trimmed), STORE_DEBOUNCE);
		return () => clearTimeout(handle);
	}, [trimmed]);
	const active = enabled && debounced.length >= STORE_MIN_QUERY;
	const search = useQuery({
		queryKey: ["spotlight", "store", debounced],
		queryFn: () =>
			backend.appState.searchApps(
				undefined,
				debounced,
				undefined,
				undefined,
				undefined,
				undefined,
				undefined,
				0,
				5,
			),
		enabled: active,
		staleTime: STALE,
		retry: false,
	});
	const items = useMemo<SpotlightItem[]>(
		() =>
			(search.data ?? []).map(([app, meta]) => {
				const href = `/store?${new URLSearchParams({ id: app.id })}`;
				return {
					id: `store:${app.id}`,
					type: "dynamic",
					kind: "store",
					label: appName(app, meta),
					context: t("palette.inExplore", "In Explore"),
					description: meta?.description || undefined,
					keywords: meta?.tags,
					icon: Store,
					iconUrl: meta?.icon ?? undefined,
					href,
					searchOnly: true,
					action: () => navigate(href),
				};
			}),
		[search.data, navigate, t],
	);
	return {
		items,
		loading: active && search.isFetching,
		pending:
			enabled && trimmed.length >= STORE_MIN_QUERY && trimmed !== debounced,
	};
}

/** The palette's own content: apps, their boards and pages, bots, chats and Explore. */
export function useSpotlightContent(options: {
	open: boolean;
	query: string;
	navigate: Navigate;
	searchStore: boolean;
	appFilter?: (appId: string) => boolean;
}) {
	const { open, query, navigate, searchStore, appFilter } = options;
	const build = useItemBuilders(navigate);
	const frecency = useSpotlightStore((state) => state.frecency);
	const surfaceAppId = useSpotlightStore(
		(state) => activeSurface(state.surfaces)?.appId,
	);
	const apps = useApps(open);
	const listed = useMemo(
		() =>
			appFilter ? apps.data?.filter(([app]) => appFilter(app.id)) : apps.data,
		[apps.data, appFilter],
	);
	const deep = useMemo(
		() => deepAppIds(listed, frecency, surfaceAppId),
		[listed, frecency, surfaceAppId],
	);
	const summaries = useBoardSummaries(deep, open);
	const askBots = useAskBots();
	const chats = useChats(open, navigate);
	const store = useStoreSearch(query, open && searchStore, navigate);

	const content = useMemo(() => {
		const items: SpotlightItem[] = [];
		const names = new Map<string, string>();
		for (const [app, meta] of listed ?? []) {
			names.set(app.id, appName(app, meta));
			items.push(build.app(app, meta));
		}
		deep.forEach((appId, index) => {
			const appLabel = names.get(appId) ?? appId;
			for (const summary of summaries.data[index] ?? []) {
				items.push(build.board(appId, appLabel, summary));
				for (const page of summary.pages)
					items.push(
						build.page(
							appId,
							`${appLabel} · ${summary.name || build.untitled}`,
							{
								...page,
								boardId: page.boardId ?? summary.id,
							},
						),
					);
			}
		});
		for (const bot of askBots) items.push(build.bot(bot));
		return [...items, ...chats, ...store.items];
	}, [listed, deep, summaries.data, askBots, chats, store.items, build]);

	return {
		items: content,
		askBots,
		loading:
			apps.isFetching || summaries.fetching || store.loading || store.pending,
	};
}

function formatRun(run: ILogMetadata, failed: string, ok: string) {
	const started = new Date(run.start / 1000);
	const seconds = Math.max(0, (run.end - run.start) / 1_000_000);
	const level = (() => {
		try {
			return logLevelFromNumber(run.log_level);
		} catch {
			return ILogLevel.Info;
		}
	})();
	const bad = level === ILogLevel.Error || level === ILogLevel.Fatal;
	return {
		label: new Intl.DateTimeFormat(undefined, {
			dateStyle: "medium",
			timeStyle: "short",
		}).format(started),
		status: `${bad ? failed : ok} · ${seconds < 10 ? seconds.toFixed(1) : Math.round(seconds)} s`,
		bad,
	};
}

function useAppScopeItems(
	scope: Extract<SpotlightScope, { type: "app" }> | null,
	navigate: Navigate,
	appEntry: [IApp, IMetadata | undefined] | undefined,
) {
	const backend = useBackend();
	const { t } = useTranslation();
	const { developerMode } = useDeveloperMode();
	const build = useItemBuilders(navigate);
	const appId = scope?.appId ?? "";
	const enabled = Boolean(scope);
	const permissions = useAppPermissions(scope?.appId);
	const summaries = useQuery({
		queryKey: ["spotlight", "app-boards", appId],
		queryFn: () => backend.boardState.getBoardSummaries(appId),
		enabled,
		staleTime: STALE,
	});
	const tables = useQuery({
		queryKey: ["spotlight", "tables", appId],
		queryFn: () => backend.dbState.listTables(appId),
		enabled,
		staleTime: STALE,
		retry: false,
	});
	const events = useQuery({
		queryKey: ["spotlight", "events", appId],
		queryFn: () => backend.eventState.getEvents(appId),
		enabled,
		staleTime: STALE,
		retry: false,
	});
	const templates = useQuery({
		queryKey: ["spotlight", "templates", appId],
		queryFn: () => backend.templateState.getTemplates(appId),
		enabled,
		staleTime: STALE,
		retry: false,
	});

	const items = useMemo<SpotlightItem[]>(() => {
		if (!scope) return [];
		const label = scope.label;
		const out: SpotlightItem[] = [];
		const app = appEntry?.[0];
		if (app) {
			const sections = resolveNavigationItems(buildNavigationItems(t), {
				visibility: app.visibility,
				developerMode,
				isPaid: (app.price ?? 0) > 0,
				can: permissions.can,
				permissionLockReason: (nav) => nav.description,
			}).filter((nav) => !nav.lock && !nav.disabled);
			for (const nav of sections) {
				const href = sectionHref(nav.href, appId);
				out.push({
					id: `app-section:${appId}:${nav.href}`,
					type: "navigation",
					kind: "setting",
					label: nav.label,
					description: nav.description,
					context: label,
					icon: nav.icon,
					keywords: [nav.group],
					href,
					action: () => navigate(href),
				});
			}
		}
		if (permissions.can(RolePermissions.WriteBoards))
			out.push({
				id: `app-new-board:${appId}`,
				type: "action",
				kind: "command",
				label: t("palette.newBoard.title", "New board…"),
				description: t(
					"palette.newBoard.description",
					"Name it here; it opens right away.",
				),
				icon: Plus,
				keywords: ["create", "flow", "board", "new"],
				action: () => {},
				scope: {
					type: "prompt",
					id: `new-board:${appId}`,
					label: t("palette.newBoard.scope", "New board in {{app}}", {
						app: label,
					}),
					icon: Plus,
					placeholder: t("palette.newBoard.placeholder", "Name of the board"),
					actions: [
						{
							id: "create",
							icon: Workflow,
							label: (text) =>
								t("palette.newBoard.create", "Create board “{{name}}”", {
									name: text,
								}),
							run: async (text) => {
								const boardId = createId();
								await backend.boardState.upsertBoard(
									appId,
									boardId,
									text,
									"",
									ILogLevel.Debug,
									IExecutionStage.Dev,
								);
								navigate(boardHref(appId, boardId));
							},
						},
					],
				},
			});
		for (const summary of summaries.data ?? []) {
			out.push(build.board(appId, label, summary));
			for (const page of summary.pages)
				out.push(
					build.page(appId, summary.name || build.untitled, {
						...page,
						boardId: page.boardId ?? summary.id,
					}),
				);
		}
		for (const table of tables.data ?? []) {
			const href = `/library/config/explore?${new URLSearchParams({ id: appId, table })}`;
			out.push({
				id: `table:${appId}:${table}`,
				type: "dynamic",
				kind: "table",
				label: table,
				context: label,
				icon: Table2,
				href,
				action: () => navigate(href),
			});
		}
		for (const event of events.data ?? []) {
			const href = `/library/config/events?${new URLSearchParams({ id: appId, event: event.id })}`;
			out.push({
				id: `event:${appId}:${event.id}`,
				type: "dynamic",
				kind: "event",
				label: event.name || build.untitled,
				context: event.active
					? event.event_type
					: t("palette.eventInactive", "{{type}} · off", {
							type: event.event_type,
						}),
				description: event.description || undefined,
				icon: Cable,
				href,
				action: () => navigate(href),
			});
		}
		for (const [, templateId, meta] of templates.data ?? []) {
			const href = sectionHref("/library/config/templates", appId);
			out.push({
				id: `template:${appId}:${templateId}`,
				type: "dynamic",
				kind: "template",
				label: meta?.name || build.untitled,
				description: meta?.description || undefined,
				context: label,
				icon: LayoutGrid,
				href,
				action: () => navigate(href),
			});
		}
		return out;
	}, [
		scope,
		appEntry,
		appId,
		t,
		developerMode,
		permissions,
		summaries.data,
		tables.data,
		events.data,
		templates.data,
		build,
		backend,
		navigate,
	]);

	return {
		items,
		loading:
			summaries.isFetching ||
			tables.isFetching ||
			events.isFetching ||
			templates.isFetching,
	};
}

function useBoardScopeItems(
	scope: Extract<SpotlightScope, { type: "board" }> | null,
	navigate: Navigate,
) {
	const backend = useBackend();
	const { t } = useTranslation();
	const build = useItemBuilders(navigate);
	const appId = scope?.appId ?? "";
	const boardId = scope?.boardId ?? "";
	const enabled = Boolean(scope);
	const summaries = useQuery({
		queryKey: ["spotlight", "app-boards", appId],
		queryFn: () => backend.boardState.getBoardSummaries(appId),
		enabled,
		staleTime: STALE,
	});
	const runs = useQuery({
		queryKey: ["spotlight", "runs", appId, boardId],
		queryFn: () =>
			backend.boardState.listRuns(
				appId,
				boardId,
				undefined,
				undefined,
				undefined,
				undefined,
				undefined,
				0,
				RUN_LIMIT,
				false,
				true,
			),
		enabled,
		staleTime: 10_000,
		retry: false,
	});
	const items = useMemo<SpotlightItem[]>(() => {
		if (!scope) return [];
		const out: SpotlightItem[] = [];
		const summary = summaries.data?.find((entry) => entry.id === boardId);
		for (const page of summary?.pages ?? [])
			out.push(build.page(appId, scope.label, { ...page, boardId }));
		const failed = t("palette.run.failed", "Failed");
		const ok = t("palette.run.ok", "Succeeded");
		for (const run of runs.data ?? []) {
			const shown = formatRun(run, failed, ok);
			out.push({
				id: `run:${appId}:${run.run_id}`,
				type: "dynamic",
				kind: "run",
				label: shown.label,
				context: shown.status,
				description: run.error_message ?? undefined,
				icon: shown.bad ? CircleAlert : Activity,
				tone: shown.bad ? "danger" : undefined,
				keywords: [run.run_id, run.event_id, run.actor?.name ?? ""],
				meta: [
					{
						label: t("palette.meta.run", "Run"),
						value: run.run_id.slice(0, 10),
					},
					{ label: t("palette.meta.version", "Version"), value: run.version },
				],
				action: () => {
					useBoardOpenRequest
						.getState()
						.requestOpen({ appId, boardId, target: { kind: "run", run } });
					navigate(boardHref(appId, boardId));
				},
			});
		}
		return out;
	}, [scope, summaries.data, runs.data, appId, boardId, build, navigate, t]);
	return { items, loading: summaries.isFetching || runs.isFetching };
}

function useBotScopeItems(
	scope: Extract<SpotlightScope, { type: "bot" }> | null,
	askBots: readonly AskBot[],
	navigate: Navigate,
) {
	const { t } = useTranslation();
	const { t: tb } = useTranslation("bots");
	return useMemo<SpotlightItem[]>(() => {
		if (!scope) return [];
		const bot = askBots.find((entry) => entry.key === scope.botKey);
		if (!bot) return [];
		const labels: Record<string, string> = {
			details: tb("workspace.tabs.details", "Details"),
			files: tb("workspace.tabs.files", "Files"),
			data: tb("workspace.tabs.data", "Data"),
			computer: tb("workspace.tabs.computer", "Computer"),
			memory: tb("workspace.tabs.memory", "Memory"),
			calendar: tb("workspace.tabs.calendar", "Calendar"),
			mail: tb("workspace.tabs.mail", "Mail"),
		};
		const chat: SpotlightItem = {
			id: `bot-chat:${bot.key}`,
			type: "action",
			kind: "command",
			label: t("palette.action.chatNextToWork", "Chat next to your work"),
			avatar: <BotFaceIcon bot={bot} />,
			action: () => askBot(bot, ""),
		};
		const open: SpotlightItem = {
			id: `bot-open:${bot.key}`,
			type: "navigation",
			kind: "nav",
			label: t("palette.action.openInBots", "Open in Bots"),
			icon: MessagesSquare,
			href: botHref(bot),
			action: () => navigate(botHref(bot)),
		};
		const panels = botPanelTabs({ botId: bot.chatBotId, bot: bot.bot }).map(
			(tab): SpotlightItem => {
				const href = botHref(bot, tab);
				return {
					id: `bot-panel:${bot.key}:${tab}`,
					type: "navigation",
					kind: "setting",
					label: labels[tab] ?? tab,
					context: bot.name,
					icon: PanelRight,
					href,
					action: () => navigate(href),
				};
			},
		);
		return [chat, open, ...panels];
	}, [scope, askBots, navigate, t, tb]);
}

/** What a scope lists; prompt scopes list their own actions. */
export function useScopeItems(
	scope: SpotlightScope | undefined,
	navigate: Navigate,
	askBots: readonly AskBot[],
	open: boolean,
) {
	const apps = useApps(open && scope?.type === "app");
	const appEntry = useMemo(
		() =>
			scope?.type === "app"
				? apps.data?.find(([app]) => app.id === scope.appId)
				: undefined,
		[apps.data, scope],
	);
	const app = useAppScopeItems(
		scope?.type === "app" ? scope : null,
		navigate,
		appEntry,
	);
	const board = useBoardScopeItems(
		scope?.type === "board" ? scope : null,
		navigate,
	);
	const bot = useBotScopeItems(
		scope?.type === "bot" ? scope : null,
		askBots,
		navigate,
	);
	switch (scope?.type) {
		case "items":
			return {
				items: typeof scope.items === "function" ? scope.items() : scope.items,
				loading: false,
			};
		case "app":
			return { items: app.items, loading: app.loading || apps.isFetching };
		case "board":
			return board;
		case "bot":
			return { items: bot, loading: false };
		default:
			return { items: [] as SpotlightItem[], loading: false };
	}
}

export function reportFailure(error: unknown, fallback: string) {
	console.error(error);
	toast.error(
		error instanceof Error && error.message ? error.message : fallback,
	);
}
