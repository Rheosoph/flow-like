import { parseAskBotResult } from "../../components/global-chat/bot-exchange";
import { computerPermissionNeed } from "../../components/global-chat/computer-permission";
import type { IToolActivityDetail } from "../../components/interfaces/chat-default/chat-db";

const MAX_CONTEXT_CHARS = 240;
const MAX_QUERY_CHARS = 512;
const MAX_PREVIEW_CHARS = 128 * 1024;
const MAX_TERMINAL_CHARS = 8 * 1024;

const TOOL_ACTIVITIES: Record<
	string,
	[IToolActivityDetail["category"], string]
> = {
	http_request: ["web", "Making an HTTP request"],
	open_url: ["web", "Reading a webpage"],
	web_fetch: ["web", "Reading a webpage"],
	webfetch: ["web", "Reading a webpage"],
	fetch_url: ["web", "Reading a webpage"],
	archive_lookup: ["web", "Checking the web archive"],
	internet_search: ["search", "Searching the web"],
	web_search: ["search", "Searching the web"],
	websearch: ["search", "Searching the web"],
	research_agent: ["search", "Researching sources"],
	list_apps: ["apps", "Checking available apps"],
	search_apps: ["apps", "Searching apps"],
	describe_app_interface: ["apps", "Inspecting an app interface"],
	call_app_chat: ["apps", "Asking an app"],
	call_app_event: ["apps", "Running an app action"],
	open_app_chat: ["apps", "Opening an app chat"],
	open_app_page: ["apps", "Opening an app page"],
	create_app: ["apps", "Creating an app"],
	fork_app: ["apps", "Copying an app"],
	storage_tool: ["files", "Working with files"],
	read_file: ["files", "Reading a file"],
	list_files: ["files", "Listing files"],
	database_tool: ["database", "Working with data"],
	forecast_tool: ["database", "Working with forecasts"],
	query: ["database", "Querying data"],
	data_studio_agent: ["database", "Working with app data"],
	flowpilot_board: ["workflow", "Working on a workflow"],
	flowpilot_widget: ["workflow", "Building an interface"],
	flowpilot_home: ["workflow", "Updating Home"],
	project_scout: ["apps", "Inspecting the project"],
	edit_flowscript: ["workflow", "Editing a workflow"],
	write_flowscript: ["workflow", "Writing a workflow"],
	patch_flowscript: ["workflow", "Updating a workflow"],
	check_flowscript: ["workflow", "Checking a workflow"],
	test_flowscript: ["workflow", "Testing a workflow"],
	commit_flowscript: ["workflow", "Saving a workflow"],
	run_board_tests: ["workflow", "Testing a workflow"],
	execute_event: ["workflow", "Running an event"],
	catalog_search: ["search", "Searching the node catalog"],
	get_declarations: ["search", "Looking up node definitions"],
	search_by_pin: ["search", "Finding compatible nodes"],
	ask_user: ["tool", "Requesting your input"],
	secret_request: ["tool", "Asking for a secret"],
	secret_list: ["tool", "Checking stored secrets"],
	room_invite: ["tool", "Inviting someone to the chat"],
	shell_run: ["terminal", "Running a command"],
	ask_bot: ["tool", "Asking another bot"],
	org_lookup: ["search", "Looking up the organization"],
	context_checkpoint: ["tool", "Saving progress"],
	model_retry: ["tool", "Waiting for the model service"],
	ui_patterns: ["tool", "Checking the layout guide"],
};

function toolKey(name: string): string {
	return (
		name
			.split(/__|[./]/)
			.at(-1)
			?.toLowerCase() ?? name.toLowerCase()
	);
}

export function getToolActivityLabel(name: string): string {
	const key = toolKey(name);
	if (TOOL_ACTIVITIES[key]) return TOOL_ACTIVITIES[key][1];
	const label = key.replace(/[_-]+/g, " ").trim();
	return label ? label[0].toUpperCase() + label.slice(1) : "Working";
}

function asRecord(value: unknown): Record<string, unknown> | undefined {
	let parsed = value;
	if (typeof value === "string" && value.length <= MAX_PREVIEW_CHARS) {
		try {
			parsed = JSON.parse(value);
		} catch {
			return undefined;
		}
	}
	return parsed && typeof parsed === "object" && !Array.isArray(parsed)
		? (parsed as Record<string, unknown>)
		: undefined;
}

function sourceFromUrl(value: unknown) {
	if (typeof value !== "string" || value.length > 8192) return undefined;
	try {
		const url = new URL(value);
		if (url.protocol !== "https:" && url.protocol !== "http:") return undefined;
		const hadQuery = !!url.search;
		url.username = "";
		url.password = "";
		url.search = "";
		url.hash = "";
		return {
			url: url.href,
			hostname: url.hostname,
			...(url.pathname !== "/" ? { path: url.pathname } : {}),
			...(hadQuery ? { linkable: false } : {}),
		};
	} catch {
		return undefined;
	}
}

/** Keep display text short and remove credentials and URL parameters from summaries. */
export function toolActivityText(value: unknown): string | undefined {
	return activityText(value, MAX_CONTEXT_CHARS);
}

function redactSecrets(text: string): string {
	return text
		.replace(
			/https?:\/\/[^\s<>"']+/gi,
			(url) => sourceFromUrl(url)?.url ?? "[URL]",
		)
		.replace(/\b(Bearer|Basic)\s+[^\s,;]+/gi, "$1 [redacted]")
		.replace(
			/\b(?:sk-|ghp_|github_pat_|xox[baprs]-|AKIA|AIza)[\w-]+/g,
			"[redacted]",
		)
		.replace(
			/\b(?:password|passwd|secret|token|api[_-]?key|authorization|cookie)\s*[:=]\s*(?:"[^"]*"|'[^']*'|[^\s,;]+)/gi,
			"[redacted]",
		);
}

function activityText(value: unknown, maxChars: number): string | undefined {
	if (typeof value !== "string") return undefined;
	const text = value.trim();
	// SDK fallback summaries can be a complete JSON argument preview.
	if (!text || /^[{[]/.test(text)) return undefined;
	const cleaned = redactSecrets(text).replace(/\s+/g, " ");
	const characters = Array.from(cleaned);
	return characters.length > maxChars
		? `${characters.slice(0, maxChars - 1).join("")}…`
		: cleaned;
}

function firstText(records: Record<string, unknown>[], keys: string[]) {
	for (const record of records) {
		for (const key of keys) {
			const value = toolActivityText(record[key]);
			if (value) return value;
		}
	}
	return undefined;
}

const RESOURCE_ID = /^[\w-]{1,128}$/;
const APP_REFERENCE_KEYS = new Set([
	"app_name",
	"appName",
	"event_name",
	"eventName",
]);

function firstId(records: Record<string, unknown>[], keys: string[]) {
	for (const record of records) {
		for (const key of keys) {
			const value = record[key];
			if (typeof value === "string" && RESOURCE_ID.test(value)) return value;
		}
	}
	return undefined;
}

type AppActivity = NonNullable<IToolActivityDetail["app"]>;

function appActivity(
	context: Record<string, unknown>[],
	results: Record<string, unknown>[],
	previous?: AppActivity,
): AppActivity | undefined {
	const records = [...context, ...results];
	const id = firstId(records, ["app_id", "appId"]) ?? previous?.id;
	if (!id) return undefined;
	const fields = {
		name: firstText(context, ["app_name", "appName"]),
		eventId: firstId(records, ["event_id", "eventId"]),
		eventName: firstText(context, ["event_name", "eventName"]),
		eventType: firstText(results, ["event_type"]),
		mcpTool: firstText(records, ["mcp_tool"]),
		runStatus: firstText(results, ["run_status"]),
	};
	return {
		...(previous?.id === id ? previous : {}),
		id,
		...Object.fromEntries(
			Object.entries(fields).filter(([, value]) => value !== undefined),
		),
	};
}

const RUN_STATUS_LABELS: Record<string, string> = {
	failed: "Run failed",
	failure: "Run failed",
	error: "Run failed",
	cancelled: "Run cancelled",
	canceled: "Run cancelled",
	stopped: "Run stopped",
	interrupted: "Run interrupted",
	timeout: "Run didn't finish in time",
	interaction_unavailable: "Run needed input it couldn't get",
	started: "Run started",
};

const SUCCEEDED = /^(?:ok|done|completed|success|succeeded)$/i;

function errorText(value: unknown): string | undefined {
	const record = asRecord(value);
	return record
		? (toolActivityText(record.message) ?? toolActivityText(record.error))
		: toolActivityText(value);
}

function mcpErrorText(results: Record<string, unknown>[]) {
	for (const result of results) {
		const inner = asRecord(result.result);
		if (inner?.isError !== true || !Array.isArray(inner.content)) continue;
		for (const block of inner.content) {
			const text = toolActivityText(asRecord(block)?.text);
			if (text) return text;
		}
	}
	return undefined;
}

/** A failed app call names the run's state and the reason a person can act on. */
function appOutcome(
	results: Record<string, unknown>[],
	runStatus: string | undefined,
): string | undefined {
	const status = firstText(results, ["status"]);
	const run = runStatus?.toLowerCase();
	if (run === "started") return RUN_STATUS_LABELS.started;
	if ((!status || SUCCEEDED.test(status)) && (!run || SUCCEEDED.test(run)))
		return undefined;
	const label =
		run && !SUCCEEDED.test(run)
			? (RUN_STATUS_LABELS[run] ?? `Run ${run.replace(/_/g, " ")}`)
			: undefined;
	// With a run status, `error` is guidance for the model; the run's own error is the reason.
	const reason =
		results.map((result) => errorText(result.run_error)).find(Boolean) ??
		mcpErrorText(results) ??
		(run ? undefined : firstText(results, ["error", "message"]));
	return [label, reason].filter(Boolean).join(" · ") || "Failed";
}

const BARE_FAILURE = /^(?:error|failed|failure)$/i;

/** Why a failed call failed, as its result states it. */
function failureReason(results: Record<string, unknown>[]) {
	return results
		.map(
			(result) => errorText(result.error) ?? toolActivityText(result.message),
		)
		.find(Boolean);
}

function collectSources(records: Record<string, unknown>[]) {
	type Source = NonNullable<IToolActivityDetail["sources"]>[number];
	const sources = new Map<string, Source>();
	const add = (value: unknown, metadata?: Record<string, unknown>) => {
		const source = sourceFromUrl(value);
		if (!source) return;
		if (metadata?.linkable === false) source.linkable = false;
		const title = toolActivityText(metadata?.title);
		const existing = sources.get(source.url);
		sources.set(source.url, {
			...existing,
			...source,
			...(title ? { title } : {}),
		});
	};
	const addRecord = (record: Record<string, unknown>) => {
		for (const key of ["url", "uri", "href", "requested_url", "source_url"])
			add(record[key], record);
		// Archive results describe the snapshot in `title`, not its original page.
		add(record.original_url);
	};
	for (const record of records) {
		addRecord(record);
		const source = asRecord(record.source);
		if (source) addRecord(source);
		for (const key of ["urls", "sources", "results"]) {
			const entries = record[key];
			if (!Array.isArray(entries)) continue;
			for (const entry of entries) {
				if (typeof entry === "string") add(entry);
				else {
					const source = asRecord(entry);
					if (source) addRecord(source);
				}
			}
		}
	}
	return [...sources.values()];
}

function collectQueries(records: Record<string, unknown>[]) {
	const queries = new Set<string>();
	const add = (value: unknown) => {
		const text = activityText(value, MAX_QUERY_CHARS);
		if (text) queries.add(text);
	};
	for (const record of records) {
		for (const key of ["query", "search_query", "searchQuery", "q"])
			add(record[key]);
		for (const key of ["queries", "search_queries", "search_query"]) {
			const entries = record[key];
			if (!Array.isArray(entries)) continue;
			for (const entry of entries) {
				if (typeof entry === "string") add(entry);
				else {
					const query = asRecord(entry);
					add(query?.query ?? query?.q ?? query?.search_query);
				}
			}
		}
	}
	return [...queries];
}

function terminalActivity(
	args: Record<string, unknown> | undefined,
	results: Record<string, unknown>[],
	previous?: IToolActivityDetail,
): IToolActivityDetail["terminal"] {
	const command = typeof args?.command === "string" ? args.command : undefined;
	const parts = Array.isArray(args?.args)
		? args.args.filter((part): part is string => typeof part === "string")
		: [];
	const line = command ? [command, ...parts].join(" ") : undefined;
	const result = results[0];
	const text = (value: unknown) => (typeof value === "string" ? value : "");
	const output = result
		? [text(result.stdout), text(result.stderr)].filter(Boolean).join("\n")
		: undefined;
	const exitCode =
		result && "exit_code" in result ? result.exit_code : undefined;
	const terminal = {
		...previous?.terminal,
		...(line ? { command: activityText(line, MAX_QUERY_CHARS) ?? "" } : {}),
		...(output !== undefined
			? { output: redactSecrets(output).slice(-MAX_TERMINAL_CHARS) }
			: {}),
		...(typeof exitCode === "number" || exitCode === null ? { exitCode } : {}),
		...(result?.timed_out === true ? { timedOut: true } : {}),
	};
	const { command: shown } = terminal;
	return shown ? { ...terminal, command: shown } : undefined;
}

/** Extract only display context. Raw arguments, request bodies and tool results stay out. */
export function buildToolActivity(
	name: string,
	data: unknown,
	previous?: IToolActivityDetail,
): IToolActivityDetail {
	const key = toolKey(name);
	const category = TOOL_ACTIVITIES[key]?.[0] ?? previous?.category ?? "tool";
	const record = asRecord(data) ?? {};
	const args = asRecord(
		record.arguments ??
			record.input ??
			record.parameters ??
			record.arguments_preview,
	);
	const result = asRecord(
		record.result ?? record.output ?? record.result_preview,
	);
	const context = [args, record].filter(
		(item): item is Record<string, unknown> => !!item,
	);
	const results = result ? [result] : [];
	// MCP providers may wrap a JSON tool result in a text content block.
	if (Array.isArray(result?.content)) {
		for (const block of result.content) {
			const content = asRecord(asRecord(block)?.text);
			if (content) results.push(content);
		}
	}
	const sources = collectSources([
		...(previous?.sources ? [{ sources: previous.sources }] : []),
		...context,
		...results,
	]);
	const queries = ["search", "apps"].includes(category)
		? collectQueries([
				...(previous
					? [{ query: previous.query, queries: previous.queries }]
					: []),
				...context,
				...results,
			])
		: [];
	const query = queries[0];
	const app = appActivity(context, results, previous?.app);
	const appRunOutcome =
		app && key.startsWith("call_app_")
			? appOutcome(results, app.runStatus)
			: undefined;
	const allTargetKeys =
		category === "files"
			? ["path", "file_path", "filePath", "filename", "prefix"]
			: category === "database"
				? [
						"table_name",
						"tableName",
						"table",
						"database_name",
						"app_name",
						"appName",
					]
				: category === "apps"
					? ["app_name", "appName", "name", "event_name", "eventName"]
					: category === "workflow"
						? [
								"board_name",
								"boardName",
								"workflow_name",
								"page_name",
								"route",
								"app_name",
								"appName",
							]
						: [];
	// The app reference shows the app and its event; repeating their names as text adds nothing.
	const targetKeys = app
		? allTargetKeys.filter((key) => !APP_REFERENCE_KEYS.has(key))
		: allTargetKeys;
	const target = firstText(context, targetKeys);
	const rawMethod =
		key === "http_request"
			? firstText([...context, ...results], ["method"])?.toUpperCase()
			: undefined;
	const method =
		rawMethod && /^(GET|HEAD|POST|PUT|PATCH|DELETE|OPTIONS)$/.test(rawMethod)
			? rawMethod
			: key === "http_request"
				? (previous?.method ??
					(args && !("method" in args) && !("method" in record)
						? "GET"
						: undefined))
				: undefined;
	const operation = ["database", "files"].includes(category)
		? firstText(context, ["operation"])
		: undefined;
	const forecastLabels: Record<string, string> = {
		list_models: "Checking forecasting models",
		run: "Running a forecast",
		list: "Listing saved predictions",
		get: "Opening a saved prediction",
		save: "Saving a prediction",
	};
	const label =
		key === "forecast_tool"
			? (forecastLabels[operation ?? ""] ??
				previous?.label ??
				"Working with forecasts")
			: key === "http_request"
				? method
					? ["GET", "HEAD"].includes(method)
						? "Fetching a URL"
						: "Sending an HTTP request"
					: "Making an HTTP request"
				: operation && /^[a-z_]+$/i.test(operation)
					? getToolActivityLabel(operation)
					: (previous?.label ?? getToolActivityLabel(name));
	const httpStatus = [...results, record]
		.map((item) => item.http_status)
		.find(
			(status) =>
				typeof status === "number" &&
				Number.isInteger(status) &&
				status >= 100 &&
				status <= 599,
		);
	const summary = toolActivityText(record.result_summary);
	const usefulSummary =
		summary && !/^(ok|done|completed|success)$/i.test(summary)
			? summary
			: undefined;
	const appInventory =
		key === "list_apps"
			? results.find(
					(item) =>
						typeof item.returned === "number" &&
						Number.isInteger(item.returned) &&
						item.returned >= 0,
				)
			: undefined;
	const appsOutcome = appInventory
		? `${appInventory.returned} app${appInventory.returned === 1 ? "" : "s"} found${appInventory.complete === false ? " · Partial inventory" : ""}`
		: undefined;
	// A summary that only repeats the status says nothing; the result's own message does.
	const failure =
		usefulSummary && BARE_FAILURE.test(usefulSummary)
			? failureReason(results)
			: undefined;
	const outcome = httpStatus
		? usefulSummary && !usefulSummary.includes(`HTTP ${httpStatus}`)
			? `HTTP ${httpStatus} · ${usefulSummary}`
			: `HTTP ${httpStatus}`
		: (appsOutcome ?? appRunOutcome ?? failure ?? usefulSummary);
	const terminal =
		key === "shell_run" ? terminalActivity(args, results, previous) : undefined;
	const exchange =
		key === "ask_bot"
			? (parseAskBotResult(
					record.result ?? record.output ?? record.result_preview,
					"",
				) ?? previous?.exchange)
			: undefined;
	const permission = results.map(computerPermissionNeed).find(Boolean);
	return {
		...previous,
		kind: "tool_activity",
		category,
		label,
		...(app ? { app } : {}),
		...(target ? { target } : {}),
		...(query ? { query } : {}),
		...(queries.length ? { queries } : {}),
		...(method ? { method } : {}),
		...(sources.length ? { sources } : {}),
		...(outcome ? { outcome } : {}),
		...(terminal ? { terminal } : {}),
		...(exchange ? { exchange } : {}),
		...(permission ? { permission } : {}),
	};
}
