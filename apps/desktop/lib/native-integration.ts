import { classifyAppEventInterface } from "@flow-like/flow-like-ui/components/global-chat/app-event-interface";
import {
	callMcpAppTool,
	describeMcpAppInterface,
} from "@flow-like/flow-like-ui/components/global-chat/app-mcp-interface";
import {
	APP_QUERY_PARAM,
	type AppQueryParam,
	appRouteUrl,
	parseAppRouteTarget,
	readAppQuery,
} from "@flow-like/flow-like-ui/lib/app-route-url";
import type { ActiveEventExecution } from "@flow-like/flow-like-ui/lib/execution-engine";
import type { NativeActionOutcome } from "@flow-like/flow-like-ui/lib/native-action-result";
import {
	type NativeSurface,
	isNativeEventExposed,
	nativeEventActionKind,
	nativeEventSettings,
} from "@flow-like/flow-like-ui/lib/native-event";
import type { NativeCustomWidget } from "@flow-like/flow-like-ui/lib/native-widget";
import { publicWebOrigin as nativeWebOrigin } from "@flow-like/flow-like-ui/lib/public-web-origin";
import type { RecentAppUse } from "@flow-like/flow-like-ui/lib/recent-apps";
import { asArray } from "@flow-like/flow-like-ui/lib/response-shape";
import { routePathsEqual } from "@flow-like/flow-like-ui/lib/route-path";
import {
	BUILTIN_RUNTIME_EVENT_TYPE_SET,
	deriveRouteMappings,
	isUsableRuntimeEvent,
} from "@flow-like/flow-like-ui/lib/runtime-route";
import type { IEvent } from "@flow-like/flow-like-ui/lib/schema/flow/event";
import type { IExecutionUsageRecord } from "@flow-like/flow-like-ui/lib/schema/usage/tracking";
import { parseUint8ArrayToJson } from "@flow-like/flow-like-ui/lib/uint8";
import {
	isUsePathname,
	pathUseUrl,
	readUseRoutePath,
} from "@flow-like/flow-like-ui/lib/use-route-url";
import type { IBackendState } from "@flow-like/flow-like-ui/state/backend-state";
import {
	NATIVE_BOT_ACTIONS,
	type NativeBotApproval,
	type NativeBotEntity,
	type NativeBotTask,
	type NativeConversation,
	type NativeConversationCache,
	dispatchNativeBotAction,
	isBotChatPathname,
	loadNativeBotCatalog,
} from "./native-bots";

export type NativeActionKind =
	| "resume_page"
	| "open_home"
	| "open_inbox"
	| "open_app"
	| "open_event"
	| "run_event"
	| "open_run"
	| "flowpilot"
	| "open_bot"
	| "ask_bot"
	| "open_conversation"
	| "run_bot_task"
	| "respond_bot_approval"
	| "capture_bot_voice"
	| "capture_bot_document"
	| "local_bot_summary"
	| "private_bot_clipboard"
	| "share";
export interface NativeAction {
	url?: string;
	botId?: string;
	conversationId?: string;
	taskId?: string;
	turnId?: string;
	approvalId?: string;
	decision?: "once" | "deny";
	path?: string;
	queryParams?: AppQueryParam[];
	kind: NativeActionKind;
	appId?: string;
	eventId?: string;
	runId?: string;
	prompt?: string;
	voice?: boolean;
	operation?: string;
	text?: string;
	files?: string[];
}
export interface NativePendingAction {
	id: string;
	scope: string;
	action: NativeAction;
	createdAt?: string;
	responseMode?: "text" | "result";
	responseDeadline?: string;
	automation?: boolean;
	backgroundDelivery?: boolean;
	backgroundError?: string;
}
import type {
	NativeNotificationIcon,
	NativeNotificationIconSource,
} from "./native-notification-icons";
export interface NativeSnapshotItem {
	icon?: NativeNotificationIcon;
	id: string;
	title: string;
	subtitle?: string;
	value?: string;
	status?: string;
	progress?: number;
	startedAt?: string;
	updatedAt?: string;
	action: NativeAction;
	/** A run executing in this app right now, never run history. */
	live?: true;
}
export type NativeWidgetKind =
	| "flowpilot"
	| "inbox"
	| "attention"
	| "recent_runs"
	| "recent_apps"
	| "usage"
	| "workspace"
	| "bots"
	| "bot_tasks"
	| "bot_approvals"
	| "event_favorites";
export interface NativeSnapshotSection {
	kind: NativeWidgetKind;
	title: string;
	state: "ready" | "unavailable" | "signed_out";
	items: NativeSnapshotItem[];
	updatedAt?: string;
	staleAt?: string;
	expiresAt?: string;
}
export interface NativeEventEntity {
	id: string;
	appId: string;
	eventId: string;
	title: string;
	subtitle: string;
	eventType: string;
	route?: string;
	pageId?: string;
	action: NativeAction;
	surfaces: NativeSurface[];
}
export interface NativeSnapshot {
	userId?: string;
	bots?: NativeBotEntity[];
	conversations?: NativeConversation[];
	botTasks?: NativeBotTask[];
	botApprovals?: NativeBotApproval[];
	customWidgets?: NativeCustomWidget[];
	version: 1;
	scope: string;
	generatedAt: string;
	/** Widgets show content older than this with its age. */
	staleAt: string;
	/** Privacy window: widgets hide this snapshot's content after it. */
	expiresAt: string;
	/** Reads that failed, so the native store keeps its previous values. */
	appsUnavailable?: true;
	eventsUnavailable?: string[];
	sections: NativeSnapshotSection[];
	events: NativeEventEntity[];
	apps: { id: string; title: string; spotlightEligible?: boolean }[];
	activePage?: { title: string; url: string };
	webOrigin?: string;
}

const settledValue = <T>(result: PromiseSettledResult<T>): T | undefined =>
	result.status === "fulfilled" ? result.value : undefined;
const NATIVE_SNAPSHOT_STALE_MS = 60 * 60_000;
const NATIVE_SNAPSHOT_RETENTION_MS = 7 * 86_400_000;
const section = (
	kind: NativeWidgetKind,
	title: string,
	items: NativeSnapshotItem[],
	available = true,
): NativeSnapshotSection => ({
	kind,
	title,
	items,
	state: available ? "ready" : "unavailable",
});

const NATIVE_EVENT_CATALOG_MAX_AGE_MS = 30 * 60_000;

export type NativeEventCatalog = Map<
	string,
	{ events: IEvent[]; fetchedAt: number }
>;

function scopeUserId(scope: string): string | undefined {
	try {
		const identity: unknown = JSON.parse(scope);
		if (Array.isArray(identity) && typeof identity[2] === "string")
			return identity[2];
	} catch {
		/* Older native callers have opaque workspace identifiers. */
	}
	return undefined;
}

/** Copies only display data into the native cache. Tokens, config and input defaults stay in-app. */
export async function loadNativeSnapshot(
	backend: IBackendState,
	scope: string,
	recent: RecentAppUse[],
	authenticated: boolean,
	now = new Date(),
	onNotificationSources?: (sources: NativeNotificationIconSource[]) => void,
	eventCatalog?: NativeEventCatalog,
	onBotTurnsRead?: Parameters<typeof loadNativeBotCatalog>[1],
	conversationCache?: NativeConversationCache,
	catalogReads?: Parameters<typeof loadNativeBotCatalog>[4],
): Promise<NativeSnapshot> {
	const userId = scopeUserId(scope);
	const [
		libraryResult,
		profileResult,
		inboxResult,
		historyResult,
		activityResult,
		usageResult,
		botCatalogResult,
	] = await Promise.allSettled([
		backend.appState.getApps(),
		backend.userState.getProfile(),
		authenticated
			? backend.userState.listNotifications(true, undefined, 0, 8)
			: Promise.resolve(undefined),
		authenticated && backend.usageState
			? backend.usageState.getRecentExecutions(8)
			: Promise.resolve(undefined),
		authenticated && backend.usageState
			? backend.usageState.getExecutionActivity(7)
			: Promise.resolve(undefined),
		authenticated && backend.usageState
			? backend.usageState.getUsageSummary()
			: Promise.resolve(undefined),
		loadNativeBotCatalog(
			backend,
			onBotTurnsRead,
			userId,
			conversationCache,
			catalogReads,
		),
	]);
	const reads = {
		apps: libraryResult,
		profile: profileResult,
		inbox: inboxResult,
		history: historyResult,
		activity: activityResult,
		usage: usageResult,
		bots: botCatalogResult,
	};
	for (const [name, result] of Object.entries(reads))
		if (result.status === "rejected")
			console.warn(`Native snapshot ${name} read failed:`, result.reason);
	const profile = settledValue(profileResult);
	const visible = new Set(profile?.apps?.map((app) => app.app_id) ?? []);
	let library = (settledValue(libraryResult) ?? []).filter(([app]) =>
		visible.has(app.id),
	);
	if (!authenticated) {
		const local = await Promise.allSettled(
			library.map(
				([app]) => backend.isLocalOnly?.(app.id) ?? Promise.resolve(false),
			),
		);
		library = library.filter(
			(_, index) =>
				local[index].status === "fulfilled" && local[index].value === true,
		);
	}
	const apps = library.map(([app, meta]) => ({
		id: app.id,
		title: meta?.name || app.id,
		spotlightEligible: false,
	}));
	const names = new Map(apps.map((app) => [app.id, app.title]));
	const events: NativeEventEntity[] = [];
	const favorites: NativeSnapshotItem[] = [];
	const nowMs = now.getTime();
	if (eventCatalog)
		for (const appId of eventCatalog.keys())
			if (!names.has(appId)) eventCatalog.delete(appId);
	const eventsByApp = new Map<string, IEvent[]>();
	const failedEventApps: string[] = [];
	const pending = library.filter(([app]) => {
		const cached = eventCatalog?.get(app.id);
		if (!cached || nowMs - cached.fetchedAt >= NATIVE_EVENT_CATALOG_MAX_AGE_MS)
			return true;
		eventsByApp.set(app.id, cached.events);
		return false;
	});
	// Bound native catalog discovery; one failed app does not hide other apps.
	for (let index = 0; index < pending.length; index += 4) {
		const batch = pending.slice(index, index + 4);
		const results = await Promise.allSettled(
			batch.map(([app]) => backend.eventState.getEvents(app.id)),
		);
		results.forEach((result, offset) => {
			const appId = batch[offset][0].id;
			if (result.status === "fulfilled" && Array.isArray(result.value)) {
				eventsByApp.set(appId, result.value);
				eventCatalog?.set(appId, { events: result.value, fetchedAt: nowMs });
				return;
			}
			const stale = eventCatalog?.get(appId);
			if (stale) eventsByApp.set(appId, stale.events);
			else {
				failedEventApps.push(appId);
				if (result.status === "rejected")
					console.warn(
						`Native snapshot events read failed for ${appId}:`,
						result.reason,
					);
			}
		});
	}
	for (const app of apps) {
		const appId = app.id;
		const appEvents = eventsByApp.get(appId);
		if (!appEvents) continue;
		app.spotlightEligible = appEvents.some(
			(event) =>
				event.active &&
				["page", "chat"].includes(classifyAppEventInterface(event)),
		);
		for (const event of appEvents) {
			const kind = nativeEventActionKind(event);
			if (!kind || !isNativeEventExposed(event)) continue;
			const settings = nativeEventSettings(event);
			const operation =
				event.event_type === "mcp" ? settings.operation : undefined;
			const action: NativeAction = {
				kind,
				appId,
				eventId: event.id,
				operation,
			};
			const entity: NativeEventEntity = {
				id: `${appId}:${event.id}${operation ? `:${operation}` : ""}`,
				appId,
				eventId: event.id,
				title: event.name || event.id,
				subtitle: names.get(appId) || appId,
				eventType: event.event_type,
				route: event.route || (event.is_default ? "/" : undefined),
				pageId: event.default_page_id || undefined,
				action,
				surfaces: settings.surfaces,
			};
			events.push(entity);
			if (settings.favorite && settings.surfaces.includes("widget"))
				favorites.push({
					id: entity.id,
					title: entity.title,
					subtitle: entity.subtitle,
					action,
				});
		}
	}
	const runItem = (run: IExecutionUsageRecord): NativeSnapshotItem => ({
		id: run.id,
		title: names.get(run.app_id || "") || "Workflow run",
		subtitle: run.status,
		status: run.status,
		startedAt: run.created_at,
		action: { kind: "open_run", appId: run.app_id || undefined, runId: run.id },
	});
	const visibleRun = (run: IExecutionUsageRecord) =>
		Boolean(run.app_id && names.has(run.app_id));
	const inbox = settledValue(inboxResult);
	const appIcons = new Map(library.map(([app, meta]) => [app.id, meta?.icon]));
	onNotificationSources?.(
		(inbox ?? []).slice(0, 8).map((item) => ({
			id: item.id,
			icon: item.icon,
			appIcon: item.app_id ? appIcons.get(item.app_id) : undefined,
		})),
	);
	const appsFailed =
		libraryResult.status === "rejected" || profileResult.status === "rejected";
	const history = settledValue(historyResult);
	const activity = settledValue(activityResult);
	const usage = settledValue(usageResult);
	const sections = [
		section("flowpilot", "FlowPilot", [
			{
				id: "flowpilot",
				title: "Ask FlowPilot",
				action: { kind: "flowpilot" },
			},
		]),
		section(
			"inbox",
			"Inbox",
			(inbox ?? []).map((item) => ({
				id: item.id,
				title: item.title,
				subtitle: item.description || undefined,
				action: { kind: "open_inbox", appId: item.app_id || undefined },
			})),
			inbox !== undefined,
		),
		section(
			"attention",
			"Needs attention",
			asArray(activity?.attention).filter(visibleRun).slice(0, 8).map(runItem),
			activity !== undefined && !appsFailed,
		),
		section(
			"recent_runs",
			"Recent runs",
			asArray(history?.items).filter(visibleRun).map(runItem),
			history !== undefined && !appsFailed,
		),
		section(
			"recent_apps",
			"Recently used apps",
			recent
				.filter((row) => names.has(row.appId))
				.slice(0, 8)
				.map((row) => ({
					id: row.appId,
					title: names.get(row.appId) ?? row.appId,
					subtitle: row.lastOpenedAt,
					action: { kind: "open_app", appId: row.appId },
				})),
			libraryResult.status === "fulfilled" &&
				profileResult.status === "fulfilled",
		),
		section(
			"usage",
			"Usage",
			usage
				? [
						{
							id: "executions",
							title: "Executions",
							value: String(usage.total_executions),
							action: { kind: "open_home" },
						},
						{
							id: "model-usage",
							title: "Model calls",
							value: String(usage.total_llm_invocations),
							action: { kind: "open_home" },
						},
						{
							id: "cost",
							title: "Recorded AI cost",
							value: `$${((usage.total_llm_price + usage.total_embedding_price) / 1_000_000).toFixed(2)}`,
							subtitle: "USD · all recorded usage",
							action: { kind: "open_home" },
						},
					]
				: [],
			usage !== undefined,
		),
		section(
			"workspace",
			"Workspace",
			[
				{
					id: "apps",
					title: "Apps",
					value: String(apps.length),
					action: { kind: "open_home" },
				},
				...(activity
					? [
							{
								id: "activity",
								title: "Account executions · last 7 days",
								value: String(activity.total),
								action: { kind: "open_home" as const },
							},
						]
					: []),
			],
			!appsFailed && activityResult.status !== "rejected",
		),
		section(
			"event_favorites",
			"Favorite Events",
			favorites.slice(0, 12),
			!appsFailed,
		),
	];
	if (!authenticated)
		for (const item of sections)
			if (["inbox", "attention", "recent_runs", "usage"].includes(item.kind))
				item.state = "signed_out";
	const botCatalog = settledValue(botCatalogResult);
	return {
		version: 1,
		scope,
		userId,
		bots: botCatalog?.bots ?? [],
		conversations: botCatalog?.conversations ?? [],
		botTasks: botCatalog?.botTasks ?? [],
		botApprovals: botCatalog?.botApprovals ?? [],
		generatedAt: now.toISOString(),
		staleAt: new Date(now.getTime() + NATIVE_SNAPSHOT_STALE_MS).toISOString(),
		expiresAt: new Date(
			now.getTime() + NATIVE_SNAPSHOT_RETENTION_MS,
		).toISOString(),
		sections: [...sections, ...(botCatalog?.sections ?? [])],
		events,
		apps,
		...(appsFailed ? { appsUnavailable: true as const } : {}),
		...(!appsFailed && failedEventApps.length
			? { eventsUnavailable: failedEventApps }
			: {}),
	};
}

export function nativeEventUrl(
	appId: string,
	event: IEvent,
	prompt?: string,
): string {
	const query = new URLSearchParams({ id: appId, eventId: event.id });
	if (prompt) query.set("message", prompt);
	return `/use?${query}`;
}

/** Missing required data goes through the existing form, with its input and consent UI. */
export function nativeQuickActionPayload(
	event: IEvent,
	text?: string,
): Record<string, unknown> | null {
	const inputs = (event.inputs ?? []).filter(
		(input) => input.data_type !== "Execution",
	);
	let supplied: Record<string, unknown> = {};
	if (text?.trim()) {
		let parsed: unknown;
		try {
			parsed = JSON.parse(text);
		} catch {
			parsed = text;
		}
		if (parsed && typeof parsed === "object" && !Array.isArray(parsed))
			supplied = parsed as Record<string, unknown>;
		else if (
			typeof parsed === "string" &&
			inputs.length === 1 &&
			inputs[0].data_type === "String" &&
			(!inputs[0].value_type || inputs[0].value_type === "Normal")
		)
			supplied = { [inputs[0].name]: parsed };
		else
			throw new Error(
				"Automation input must be a JSON object keyed by Event input names, or text for a single String input.",
			);
		for (const name of Object.keys(supplied))
			if (!inputs.some((input) => input.name === name))
				throw new Error(`This Event has no input named ${name}.`);
	}
	const entries: [string, unknown][] = [];
	for (const input of inputs) {
		if (Object.hasOwn(supplied, input.name)) {
			const value = supplied[input.name];
			if (!nativeInputMatches(input, value))
				throw new Error(
					`Input ${input.name} must match its ${input.value_type || "Normal"} ${input.data_type} type.`,
				);
			entries.push([input.name, value]);
			continue;
		}
		if (input.default_value?.length) {
			try {
				const parsed = parseUint8ArrayToJson(input.default_value);
				if (parsed == null) return null;
				entries.push([input.name, parsed]);
			} catch {
				return null;
			}
		} else if (!input.optional) return null;
	}
	return Object.fromEntries(entries);
}

function nativeInputMatches(
	input: NonNullable<IEvent["inputs"]>[number],
	value: unknown,
): boolean {
	if (value == null) return input.optional === true;
	const scalar = (item: unknown): boolean => {
		switch (input.data_type) {
			case "String":
			case "PathBuf":
				return typeof item === "string";
			case "Boolean":
				return typeof item === "boolean";
			case "Integer":
				return typeof item === "number" && Number.isSafeInteger(item);
			case "Byte":
				return (
					typeof item === "number" &&
					Number.isInteger(item) &&
					item >= 0 &&
					item <= 255
				);
			case "Float":
				return typeof item === "number" && Number.isFinite(item);
			case "Date":
				return typeof item === "string" && Number.isFinite(Date.parse(item));
			case "Struct":
			case "Geometry":
				return !!item && typeof item === "object" && !Array.isArray(item);
			case "Generic":
				return item !== undefined;
			default:
				return false;
		}
	};
	if (input.value_type === "Array" || input.value_type === "HashSet")
		return Array.isArray(value) && value.every(scalar);
	if (input.value_type === "HashMap")
		return (
			typeof value === "object" &&
			!Array.isArray(value) &&
			Object.values(value).every(scalar)
		);
	return scalar(value);
}

export interface NativeDispatchContext {
	scope: string;
	getWebOrigin?: () => Promise<string | undefined>;
	backend: IBackendState;
	navigate: (url: string) => void;
	bot?: (action: NativeAction) => Promise<void>;
	complete?: (outcome: NativeActionOutcome) => Promise<void>;
	flowpilot: (
		prompt?: string,
		voice?: boolean,
		files?: string[],
	) => Promise<void> | void;
	execute: (
		appId: string,
		event: IEvent,
		payload: Record<string, unknown>,
		requestId: string,
	) => Promise<unknown>;
	callEvent?: (
		appId: string,
		event: IEvent,
		input?: string,
	) => Promise<void> | void;
	mcp?: (
		appId: string,
		event: IEvent,
		tool: NativeMcpTool,
		requestId: string,
		input?: string,
	) => Promise<void> | void;
	isCurrent: () => boolean;
}

export async function dispatchNativeAction(
	request: NativePendingAction,
	context: NativeDispatchContext,
): Promise<void> {
	if (!request.id || request.scope !== context.scope || !context.isCurrent())
		throw new Error("This action belongs to a different account or workspace.");
	if (request.backgroundError)
		throw new Error(request.backgroundError.slice(0, 1000));
	if (request.backgroundDelivery) {
		const created = Date.parse(request.createdAt ?? "");
		if (
			request.responseMode ||
			!["ask_bot", "respond_bot_approval"].includes(request.action.kind) ||
			!Number.isFinite(created) ||
			created > Date.now() + 60_000 ||
			created + 86_400_000 <= Date.now()
		)
			throw new Error(
				"This queued bot action expired. Open the conversation to try again.",
			);
	}
	const deadline = request.responseDeadline
		? Date.parse(request.responseDeadline)
		: undefined;
	if (
		deadline !== undefined &&
		(!Number.isFinite(deadline) || deadline <= Date.now())
	)
		throw new Error(
			"This automation request expired. Run it again to get a response.",
		);
	const action = request.action;
	if (action.kind === "resume_page") {
		const origin = await context.getWebOrigin?.();
		if (!context.isCurrent()) return;
		const target = resumePageAction(action.url, origin);
		if (!target)
			throw new Error(
				"This continuation link is not an available page in this workspace.",
			);
		await dispatchNativeAction({ ...request, action: target }, context);
		return;
	}
	if (
		NATIVE_BOT_ACTIONS.has(action.kind) ||
		(action.kind === "share" && action.botId)
	) {
		await dispatchNativeBotAction(request, context);
		return;
	}
	if (action.kind === "open_home") {
		context.navigate("/");
		return;
	}
	if (action.kind === "open_inbox") {
		context.navigate("/notifications");
		return;
	}
	if (action.kind === "flowpilot" || action.kind === "share") {
		await context.flowpilot(
			action.prompt || action.text,
			action.voice,
			action.files,
		);
		return;
	}
	if (!action.appId) throw new Error("This native action is missing its app.");
	await context.backend.appState.getApp(action.appId);
	if (!context.isCurrent()) return;
	if (action.kind === "open_app") {
		const target = parseAppRouteTarget(action.path, action.queryParams);
		const profile = await context.backend.userState.getProfile();
		if (!context.isCurrent()) return;
		if (!profile.apps?.some((app) => app.app_id === action.appId))
			throw new Error("This app is no longer in the selected workspace.");
		if (target.path) {
			let mapping =
				await context.backend.routeState.getRouteByPathAuthoritative(
					action.appId,
					target.path,
				);
			if (!context.isCurrent()) return;
			// Some native route stores compare raw paths and omit synthesized root routes.
			// Resolve the runtime's canonical candidate, then verify its fresh Event below.
			if (!mapping) {
				const events = await context.backend.eventState.getEvents(
					action.appId,
					true,
				);
				if (!context.isCurrent()) return;
				mapping =
					deriveRouteMappings(events).find((route) =>
						routePathsEqual(route.path, target.path),
					) ?? null;
			}
			if (!mapping || !routePathsEqual(mapping.path, target.path))
				throw new Error(
					"This path is no longer available in the selected app.",
				);
			const event = await context.backend.eventState.getEventAuthoritative(
				action.appId,
				mapping.eventId,
			);
			if (!context.isCurrent()) return;
			const currentPath = event.route || (event.is_default ? "/" : undefined);
			if (
				currentPath === undefined ||
				!routePathsEqual(currentPath, target.path) ||
				!isUsableRuntimeEvent(event, BUILTIN_RUNTIME_EVENT_TYPE_SET)
			)
				throw new Error("This app path no longer opens an active interface.");
		}
		context.navigate(appRouteUrl(action.appId, target));
		return;
	}
	if (action.kind === "open_run") {
		context.navigate(
			`/library/config/analytics?id=${encodeURIComponent(action.appId)}`,
		);
		return;
	}
	if (!action.eventId)
		throw new Error("This native action is missing its Event.");
	const event = await context.backend.eventState.getEventAuthoritative(
		action.appId,
		action.eventId,
	);
	if (!context.isCurrent()) return;
	if (!isNativeEventExposed(event))
		throw new Error(
			"This Event is no longer available to native integrations.",
		);
	if (request.responseMode) {
		if (action.operation && event.event_type !== "mcp")
			throw new Error("This Event no longer exposes that operation.");
		const profile = await context.backend.userState.getProfile();
		if (!context.isCurrent()) return;
		if (!profile.apps?.some((app) => app.app_id === action.appId))
			throw new Error("This app is no longer in the selected workspace.");
		if (
			!nativeEventSettings(event).surfaces.some(
				(surface) => surface === "siri" || surface === "shortcuts",
			)
		)
			throw new Error(
				"This Event is no longer available to device automations.",
			);
		if (!context.callEvent)
			throw new Error(
				"This app version cannot return Event results to device automations.",
			);
		await context.callEvent(action.appId, event, action.text || action.prompt);
		return;
	}
	if (event.event_type === "mcp") {
		if (action.kind !== "run_event" || !context.mcp)
			throw new Error("This MCP entry point cannot run here.");
		const tool = await resolveNativeMcpTool(
			context.backend,
			action.appId,
			event,
			action.operation,
		);
		if (context.isCurrent())
			await context.mcp(
				action.appId,
				event,
				tool,
				request.id,
				action.text || action.prompt,
			);
		return;
	}
	if (action.operation)
		throw new Error("This Event no longer exposes that operation.");
	const url = nativeEventUrl(action.appId, event, action.prompt || action.text);
	context.navigate(url);
	if (
		action.kind === "run_event" &&
		nativeEventActionKind(event) === "run_event"
	) {
		const payload = nativeQuickActionPayload(
			event,
			action.text || action.prompt,
		);
		if (payload !== null)
			await context.execute(action.appId, event, payload, request.id);
	}
}

export interface NativeMcpTool {
	name: string;
	description?: string;
	inputSchema?: Record<string, unknown>;
}

export async function resolveNativeMcpTool(
	backend: IBackendState,
	appId: string,
	event: IEvent,
	operation?: string,
): Promise<NativeMcpTool> {
	if (
		!isNativeEventExposed(event) ||
		event.event_type !== "mcp" ||
		!operation ||
		nativeEventSettings(event).operation !== operation
	)
		throw new Error(
			"This MCP operation is no longer available to native integrations.",
		);
	const inventory = await describeMcpAppInterface(
		backend.eventState,
		appId,
		event.id,
	);
	const tool = inventory.tools.find(
		(item: unknown) =>
			!!item &&
			typeof item === "object" &&
			(item as NativeMcpTool).name === operation,
	);
	if (!tool)
		throw new Error(
			"The selected MCP tool is no longer registered. Update this Event's native settings.",
		);
	return tool as NativeMcpTool;
}

/** Recheck saved exposure after the arguments form has been open, before making a tool call. */
export async function executeNativeMcpOperation(
	backend: IBackendState,
	appId: string,
	eventId: string,
	operation: string,
	args: unknown,
	isCurrent: () => boolean,
) {
	if (!args || typeof args !== "object" || Array.isArray(args))
		throw new Error("Tool arguments must be a JSON object.");
	if (!isCurrent()) throw new Error("The active account or workspace changed.");
	const event = await backend.eventState.getEventAuthoritative(appId, eventId);
	if (!isCurrent()) throw new Error("The active account or workspace changed.");
	await resolveNativeMcpTool(backend, appId, event, operation);
	if (!isCurrent()) throw new Error("The active account or workspace changed.");
	return callMcpAppTool(
		backend.eventState,
		appId,
		eventId,
		{
			mcp_tool: operation,
			payload: args,
		},
		() => {
			if (!isCurrent())
				throw new Error("The active account or workspace changed.");
		},
	);
}

/** Deep links can open surfaces; executing Events always comes from the native action queue. */
export function nativeNavigationRequest(
	raw: string,
	scope: string,
): NativePendingAction | undefined {
	let url: URL;
	try {
		url = new URL(raw);
	} catch {
		return;
	}
	if (
		url.protocol === "flow-like:" &&
		url.hostname === "continue" &&
		!url.username &&
		!url.password &&
		!url.port &&
		!url.hash &&
		["", "/"].includes(url.pathname) &&
		url.searchParams.getAll("scope").length === 1 &&
		url.searchParams.get("scope") === scope &&
		url.searchParams.getAll("url").length === 1
	) {
		return {
			id: crypto.randomUUID(),
			scope,
			action: {
				kind: "resume_page",
				url: url.searchParams.get("url") ?? undefined,
			},
		};
	}
	if (
		url.protocol !== "flow-like:" ||
		url.hostname !== "native" ||
		url.username ||
		url.password ||
		url.port ||
		url.hash
	)
		return;
	if (url.pathname === "/home")
		return { id: crypto.randomUUID(), scope, action: { kind: "open_home" } };
	if (url.searchParams.get("scope") !== scope) return;
	if (isBotChatPathname(url.pathname))
		return { id: crypto.randomUUID(), scope, action: { kind: "open_bot" } };
	if (
		["/bot", "/conversation", "/bot-task", "/bot-approval"].includes(
			url.pathname,
		)
	) {
		const botId = url.searchParams.get("botId") || undefined;
		const conversationId = url.searchParams.get("conversationId") || undefined;
		if (!botId && !conversationId) return;
		return {
			id: crypto.randomUUID(),
			scope,
			action: {
				kind: conversationId ? "open_conversation" : "open_bot",
				botId,
				conversationId,
				taskId: url.searchParams.get("taskId") || undefined,
				turnId: url.searchParams.get("turnId") || undefined,
				approvalId: url.searchParams.get("approvalId") || undefined,
			},
		};
	}
	if (url.pathname === "/flowpilot" || url.pathname === "/inbox")
		return {
			id: crypto.randomUUID(),
			scope,
			action: {
				kind: url.pathname === "/flowpilot" ? "flowpilot" : "open_inbox",
			},
		};
	const appId = url.searchParams.get("appId") || undefined;
	if (url.pathname === "/app") {
		if (!appId) return;
		try {
			const query = url.searchParams.get("queryParams");
			const target = parseAppRouteTarget(
				url.searchParams.get("path") ?? undefined,
				query === null ? undefined : JSON.parse(query),
			);
			return {
				id: crypto.randomUUID(),
				scope,
				action: { kind: "open_app", appId, ...target },
			};
		} catch {
			return;
		}
	}
	if (url.pathname === "/run")
		return {
			id: crypto.randomUUID(),
			scope,
			action: {
				kind: "open_run",
				appId,
				runId: url.searchParams.get("runId") || undefined,
			},
		};
	if (url.pathname === "/page")
		return {
			id: crypto.randomUUID(),
			scope,
			action: {
				kind: "open_event",
				appId,
				eventId: url.searchParams.get("eventId") || undefined,
			},
		};
}

/** Continuation links carry navigation only; live access checks run in the normal dispatcher. */
export function resumePageAction(
	raw?: string,
	webOrigin?: string,
): NativeAction | undefined {
	if (
		!raw ||
		raw.length > 16_384 ||
		!webOrigin ||
		nativeWebOrigin(webOrigin) !== webOrigin
	)
		return;
	try {
		const url = new URL(raw);
		if (
			url.protocol !== "https:" ||
			url.origin !== webOrigin ||
			url.username ||
			url.password ||
			url.hash ||
			raw.includes("\\") ||
			Array.from(raw).some((character) => character.charCodeAt(0) < 32)
		)
			return;
		const params = url.searchParams;
		if (
			["bot", "conversation", "id", "eventId", "route", APP_QUERY_PARAM].some(
				(key) => params.getAll(key).length > 1,
			)
		)
			return;
		if (isBotChatPathname(url.pathname)) {
			const conversationId = params.get("conversation");
			const botId = params.get("bot");
			if (conversationId)
				return {
					kind: "open_conversation",
					conversationId,
					botId: botId || undefined,
				};
			return { kind: "open_bot", botId: botId || undefined };
		}
		if (!isUsePathname(url.pathname)) return;
		const appId = params.get("id");
		if (!appId) return;
		const path = readUseRoutePath(url.pathname) ?? params.get("route");
		if (path !== null) {
			const queryParams = Array.from(
				readAppQuery(url.search),
				([name, value]) => ({ name, value }),
			);
			return {
				kind: "open_app",
				appId,
				...parseAppRouteTarget(path, queryParams),
			};
		}
		const eventId = params.get("eventId");
		if (eventId) return { kind: "open_event", appId, eventId };
		return { kind: "open_app", appId };
	} catch {
		return;
	}
}

export function withNativeActiveRuns(
	snapshot: NativeSnapshot,
	runs: ActiveEventExecution[],
): NativeSnapshot {
	const visible = new Set(snapshot.apps.map((app) => app.id));
	const active: NativeSnapshotItem[] = runs
		.filter(
			(run) =>
				visible.has(run.appId) && (!run.scope || run.scope === snapshot.scope),
		)
		.map((run) => ({
			id: run.runId || run.streamId,
			title: run.title,
			subtitle: "Running",
			status: "running",
			startedAt: run.startedAt,
			live: true as const,
			action: {
				kind: "open_run",
				appId: run.appId,
				eventId: run.eventId,
				runId: run.runId || run.streamId,
			},
		}));
	const ids = new Set(active.map((item) => item.id));
	return {
		...snapshot,
		sections: snapshot.sections.map((section) =>
			section.kind === "recent_runs"
				? {
						...section,
						// A failed history read stays unavailable so the native store keeps the last history.
						state:
							active.length && section.state !== "unavailable"
								? "ready"
								: section.state,
						items: [
							...active,
							...section.items.filter((item) => !ids.has(item.id)),
						].slice(0, 12),
					}
				: section,
		),
	};
}

export { nativeWebOrigin };

export function withNativeActivePage(
	snapshot: NativeSnapshot,
	pathname: string,
	query: string,
	webOrigin?: string,
): NativeSnapshot {
	const next = {
		...snapshot,
		webOrigin,
		activePage: undefined as NativeSnapshot["activePage"],
	};
	if (
		webOrigin &&
		nativeWebOrigin(webOrigin) === webOrigin &&
		isBotChatPathname(pathname.replace(/\/$/, ""))
	) {
		const params = new URLSearchParams(query);
		const selectedBot = params.get("bot") || "general";
		const bot = snapshot.bots?.find(
			(bot) => bot.id === selectedBot || bot.system === selectedBot,
		);
		const conversation = snapshot.conversations?.find(
			(conversation) => conversation.id === params.get("conversation"),
		);
		if (conversation)
			next.activePage = {
				title: conversation.title,
				url: `${webOrigin}/chat?conversation=${encodeURIComponent(conversation.id)}`,
			};
		else if (bot)
			next.activePage = {
				title: bot.title,
				url: `${webOrigin}/chat?bot=${encodeURIComponent(bot.id)}`,
			};
		return next;
	}
	if (
		!webOrigin ||
		nativeWebOrigin(webOrigin) !== webOrigin ||
		!isUsePathname(pathname)
	)
		return next;
	const params = new URLSearchParams(query);
	if (
		["id", "eventId", "route", APP_QUERY_PARAM].some(
			(key) => params.getAll(key).length > 1,
		)
	)
		return next;
	const appId = params.get("id");
	if (!snapshot.apps.some((app) => app.id === appId)) return next;
	let route: string | null;
	try {
		route = readUseRoutePath(pathname) ?? params.get("route");
	} catch {
		return next;
	}
	const event = snapshot.events.find(
		(event) =>
			event.appId === appId &&
			(route !== null
				? event.route !== undefined && routePathsEqual(event.route, route)
				: event.eventId === params.get("eventId")) &&
			event.action.kind === "open_event",
	);
	if (event) {
		let href = nativeEventUrl(event.appId, { id: event.eventId } as IEvent);
		const appOwnedQuery = params.has(APP_QUERY_PARAM);
		const handoffRoute = route ?? (appOwnedQuery ? event.route : undefined);
		if (appOwnedQuery && handoffRoute === undefined) return next;
		if (handoffRoute !== undefined) {
			try {
				const queryParams = appOwnedQuery
					? Array.from(readAppQuery(query), ([name, value]) => ({
							name,
							value,
						}))
					: [];
				href = appRouteUrl(
					event.appId,
					parseAppRouteTarget(handoffRoute, queryParams),
				);
			} catch {
				return next;
			}
		}
		next.activePage = {
			title: event.title,
			url: new URL(pathUseUrl(new URL(href, webOrigin)), webOrigin).href,
		};
	}
	return next;
}
