import type { IProfile } from "@flow-like/flow-like-ui";
import { getApiUrl } from "@flow-like/flow-like-ui/lib/api-url";
import { SignInRequiredError } from "@flow-like/flow-like-ui/lib/auth/sign-in-required";
import {
	BOARD_FORMAT_HEADER,
	CURRENT_BOARD_FORMAT_VERSION,
} from "@flow-like/flow-like-ui/lib/board-format";
import {
	closedWithin,
	lingerUntilClosed,
} from "@flow-like/flow-like-ui/lib/execution/linger";
import { fetch as tauriFetch } from "@tauri-apps/plugin-http";
import { type EventSourceMessage, createEventSource } from "eventsource-client";
import type { AuthContextProps } from "react-oidc-context";
import {
	ApiResponseError,
	apiErrorDiagnostic,
	apiResponseError,
	redactApiPathSecrets,
	upstreamFailureInSuccess,
} from "./api-error";
import {
	authForHub,
	hubAuthHeaders,
	renewHubAuth,
	withHubAuth,
} from "./hub-auth";
import {
	DEFAULT_CONNECT_TIMEOUT_MS,
	DISPATCH_REQUEST_TIMEOUT_MS,
	STREAM_HEADER_TIMEOUT_MS,
	requestTimeoutMs,
	withRequestDeadline,
} from "./request-deadline";

export interface FetcherOptions extends RequestInit {
	/** Overrides the route-class deadline for one call. */
	timeoutMs?: number;
}

const TRANSPORT_FAILURE_MARKERS = [
	"Failed to fetch",
	"NetworkError",
	"Network request failed",
	"fetch failed",
	// plugin-http rejects with reqwest's bare error text rather than an Error.
	"error sending request",
	"request or response body error",
];

/**
 * A request that produced no HTTP response. Connection failures become
 * `Network unavailable: …` so callers can tell them apart from a server
 * verdict; anything else keeps its own text, with the original as the cause.
 */
export function requestFailure(error: unknown, route: string): Error {
	const message = error instanceof Error ? error.message : String(error);
	if (TRANSPORT_FAILURE_MARKERS.some((marker) => message.includes(marker))) {
		return new Error(`Network unavailable: ${route}`, { cause: error });
	}
	if (error instanceof Error) return error;
	return new Error(`Error fetching data from ${route}: ${message}`, {
		cause: error,
	});
}

const PROTECTED_APP_ROUTE_SEGMENTS = new Set([
	"payments",
	"marketplace",
	"analytics",
	"api",
	"board",
	"comments",
	"data",
	"db",
	"events",
	"flowpilot-builds",
	"fork",
	"graph",
	"invoke",
	"locked",
	"nodes",
	"notifications",
	"packages",
	"pages",
	"publication",
	"roles",
	"routes",
	"sales",
	"settings",
	"team",
	"templates",
	"visibility",
	"widgets",
]);

function constructUrl(profile: IProfile, path: string): string {
	return getApiUrl(profile, path);
}

function cleanApiPath(path: string): string {
	return path
		.replace(/^\/+/, "")
		.replace(/^api\/v1\/+/, "")
		.split(/[?#]/, 1)[0];
}

function methodOf(options?: RequestInit, fallback = "GET"): string {
	return (options?.method ?? fallback).toUpperCase();
}

function isProtectedAppRoute(path: string, method: string): boolean {
	const parts = cleanApiPath(path).split("/").filter(Boolean);
	if (parts[0] !== "apps" || parts.length < 2) return false;

	const appOrRoute = parts[1];
	if (appOrRoute === "search" || appOrRoute === "nodes") return false;
	if (appOrRoute === "new") return true;

	if (parts.length === 2) return method !== "GET";

	const segment = parts[2];
	if (segment === "comments") return method !== "GET";
	if (segment === "fork" && parts[3] === "preview" && method === "GET") {
		return false;
	}
	// The hub checks the original's offline fork policy for a signed snapshot.
	if (
		segment === "fork" &&
		parts.length === 5 &&
		parts[3] === "upstream" &&
		parts[4] === "snapshot" &&
		method === "POST"
	) {
		return false;
	}
	if (
		segment === "fork" &&
		parts[3] === "offline" &&
		parts[4] === "begin" &&
		method === "POST"
	) {
		return false;
	}
	if (segment === "meta") return method !== "GET";
	return PROTECTED_APP_ROUTE_SEGMENTS.has(segment);
}

export function requestSilentRenew(auth: AuthContextProps, reason: string) {
	return renewHubAuth(auth).catch((error) => {
		console.warn(`[Auth] Silent renew failed ${reason}`);
		throw error;
	});
}

export function ensureProtectedAppRouteAuth(
	path: string,
	auth?: AuthContextProps | null,
	method = "GET",
	accessToken = auth?.user?.access_token,
): void {
	if (!isProtectedAppRoute(path, method)) return;
	if (accessToken) return;

	throw new SignInRequiredError(path);
}

type SSEMessage = {
	event?: string;
	data: string;
	id?: string;
	raw: string;
};

function tryParseJSON<T>(text: string): T | null {
	try {
		return JSON.parse(text) as T;
	} catch {
		return null;
	}
}

/**
 * Parse SSE events from a text buffer.
 * Returns parsed events and remaining incomplete buffer.
 */
function parseSSEBuffer(buffer: string): {
	events: SSEMessage[];
	remaining: string;
} {
	const events: SSEMessage[] = [];
	const parts = buffer.split("\n\n");

	// Last part might be incomplete, keep it as remaining
	const remaining = parts.pop() ?? "";

	for (const part of parts) {
		if (!part.trim()) continue;

		let event: string | undefined;
		const dataLines: string[] = [];
		let id: string | undefined;

		for (const line of part.split("\n")) {
			if (line.startsWith("event:")) {
				event = line.slice(6).trim();
			} else if (line.startsWith("data:")) {
				// A payload containing newlines arrives as one data: line per
				// newline — accumulate, never overwrite. Only the optional
				// single leading space is stripped; trimming would destroy
				// whitespace-only tokens.
				const value = line.slice(5);
				dataLines.push(value.startsWith(" ") ? value.slice(1) : value);
			} else if (line.startsWith("id:")) {
				id = line.slice(3).trim();
			}
		}

		if (dataLines.length > 0) {
			events.push({ event, data: dataLines.join("\n"), id, raw: part });
		}
	}

	return { events, remaining };
}

/**
 * Stream fetcher using raw fetch for POST requests (more reliable with Tauri)
 * and eventsource-client for GET requests. With `awaitStreamClose` a POST stream
 * settles only once the server ended it, which is when the run's logs can be read.
 */
export async function streamFetcher<T>(
	profile: IProfile,
	path: string,
	options?: RequestInit,
	auth?: AuthContextProps,
	onMessage?: (data: T) => void,
	onJsonResponse?: (data: unknown) => Promise<void>,
	awaitStreamClose = false,
): Promise<void> {
	const method = methodOf(options);
	const scopedAuth = authForHub(profile, auth);
	ensureProtectedAppRouteAuth(path, scopedAuth, method);
	const authHeader: Record<string, string> = {
		[BOARD_FORMAT_HEADER]: String(CURRENT_BOARD_FORMAT_VERSION),
		...(scopedAuth?.user?.access_token
			? { Authorization: `Bearer ${scopedAuth.user.access_token}` }
			: {}),
	};
	const url = constructUrl(profile, path);

	console.log("[SSE Debug] Starting stream to:", redactApiPathSecrets(url));
	console.log("[SSE Debug] Method:", method);
	console.log("[SSE Debug] Has body:", !!options?.body);
	console.log("[SSE Debug] Has auth token:", !!authHeader.Authorization);

	// For POST/PUT requests, use raw fetch streaming (more reliable with Tauri)
	if (method === "POST" || method === "PUT") {
		const bodyBytes =
			typeof options?.body === "string" ? options.body.length : 0;
		await streamFetcherRaw<T>(
			url,
			options,
			authHeader,
			streamHeaderTimeoutMs(path, method, bodyBytes),
			profile,
			scopedAuth,
			onMessage,
			onJsonResponse,
			awaitStreamClose,
		);
		return;
	}

	// For GET requests, use eventsource-client
	await streamFetcherEventSource<T>(
		url,
		options,
		authHeader,
		profile,
		scopedAuth,
		onMessage,
	);
}

/**
 * A dispatch route (event or board invoke) sends its headers only after the
 * whole dispatch — compile, admission, executor cold start — so its stream
 * waits as long as the route's JSON deadline. Other streams answer at once.
 */
function streamHeaderTimeoutMs(
	path: string,
	method: string,
	bodyBytes: number,
): number {
	const apiPath = cleanApiPath(path);
	if (requestTimeoutMs(apiPath, method) !== DISPATCH_REQUEST_TIMEOUT_MS) {
		return STREAM_HEADER_TIMEOUT_MS;
	}
	return requestTimeoutMs(apiPath, method, bodyBytes);
}

/**
 * Raw fetch streaming implementation for POST/PUT requests
 */
async function streamFetcherRaw<T>(
	url: string,
	options: RequestInit | undefined,
	authHeader: Record<string, string>,
	headerTimeoutMs: number,
	profile: IProfile,
	auth: AuthContextProps | undefined,
	onMessage?: (data: T) => void,
	onJsonResponse?: (data: unknown) => Promise<void>,
	awaitStreamClose = false,
): Promise<void> {
	const abortController = new AbortController();
	// The caller's signal cancels the stream for its whole life, not only until
	// headers arrive as the deadline's own forwarding does.
	const upstream = options?.signal;
	const forwardAbort = () => abortController.abort();
	upstream?.addEventListener("abort", forwardAbort);
	if (upstream?.aborted) abortController.abort();

	try {
		// Bounded until headers arrive, then released — the reader below owns
		// `abortController` and terminates the long-lived stream through it.
		const response = await withRequestDeadline(
			url,
			async ({ signal, release }) => {
				const send = (token?: string) =>
					tauriFetch(url, {
						method: options?.method ?? "POST",
						headers: hubAuthHeaders(
							{
								Accept: "text/event-stream",
								"Content-Type": "application/json",
								...((options?.headers as Record<string, string>) ?? {}),
								...authHeader,
							},
							token,
						),
						body: options?.body,
						connectTimeout: DEFAULT_CONNECT_TIMEOUT_MS,
						signal,
					});
				const res = await withHubAuth(profile, auth, send);
				release();
				return res;
			},
			{ timeoutMs: headerTimeoutMs, controller: abortController },
		);

		if (!response.ok) {
			const errorText = await response.text();
			throw apiResponseError(response, errorText, url);
		}

		if (
			response.headers.get("content-type")?.split(";", 1)[0].trim() ===
			"application/json"
		) {
			if (!onJsonResponse) {
				abortController.abort();
				throw new Error("Expected an event stream, received a JSON response");
			}
			const data = await withRequestDeadline(
				url,
				() => readStreamReceipt(response, abortController),
				{ timeoutMs: STREAM_HEADER_TIMEOUT_MS, controller: abortController },
			);
			if (abortController.signal.aborted)
				throw new DOMException("Execution cancelled", "AbortError");
			await onJsonResponse(data);
			return;
		}

		if (!response.body) {
			throw new Error("Response body is null - streaming not supported");
		}

		console.log(
			"[SSE Debug] Connected to SSE stream (raw fetch):",
			redactApiPathSecrets(url),
		);

		await readSSEStream(response.body, onMessage, awaitStreamClose);
	} finally {
		upstream?.removeEventListener("abort", forwardAbort);
	}
}

async function readStreamReceipt(
	response: Response,
	controller: AbortController,
): Promise<unknown> {
	const reader = response.body?.getReader();
	if (!reader) throw new Error("Execution response body is missing");
	const decoder = new TextDecoder();
	let bytes = 0;
	let text = "";
	try {
		while (true) {
			const chunk = await reader.read();
			if (chunk.done) break;
			bytes += chunk.value.byteLength;
			if (bytes > 64 * 1024) {
				controller.abort();
				throw new Error("Execution receipt exceeds the size limit");
			}
			text += decoder.decode(chunk.value, { stream: true });
		}
		return JSON.parse(text + decoder.decode());
	} finally {
		reader.releaseLock();
	}
}

async function readSSEStream<T>(
	body: ReadableStream<Uint8Array>,
	onMessage?: (data: T) => void,
	awaitStreamClose = false,
): Promise<void> {
	const reader = body.getReader();
	const decoder = new TextDecoder();
	let buffer = "";
	let lingering = false;

	try {
		while (true) {
			const { done, value } = await reader.read();

			if (done) {
				console.log("[SSE Debug] Stream ended (done=true)");
				// Process any remaining buffer
				if (buffer.trim()) {
					const { events } = parseSSEBuffer(`${buffer}\n\n`);
					for (const event of events) {
						processSSEEvent(event, onMessage);
					}
				}
				break;
			}

			buffer += decoder.decode(value, { stream: true });
			const { events, remaining } = parseSSEBuffer(buffer);
			buffer = remaining;

			// Deliver the whole decoded batch before acting on a terminal
			// event — the executor coalesces trailing chat_out/usage events
			// into the same network chunk as `completed`.
			let terminal = false;
			for (const event of events) {
				const result = processSSEEvent(event, onMessage);
				if (result === "completed" || result === "error") {
					console.log("[SSE Debug] Received terminal event:", result);
					terminal = true;
				}
			}
			if (terminal) {
				lingering = true;
				const closed = lingerUntilClosed(reader);
				if (awaitStreamClose) await closedWithin(closed);
				return;
			}
		}
	} finally {
		if (!lingering) {
			try {
				reader.releaseLock();
			} catch {
				// Ignore errors when releasing lock - stream may already be closed
			}
		}
	}
}

/**
 * Process a single SSE event, returns the event type for terminal detection
 */
function processSSEEvent<T>(
	event: SSEMessage,
	onMessage?: (data: T) => void,
): string {
	const evt = event.event ?? "message";
	console.log("[SSE Debug] Received event:", evt);

	const parsedData = tryParseJSON<T>(event.data);
	if (parsedData && onMessage) {
		onMessage(parsedData);
	} else if (event.data && !event.data.startsWith("keep-alive")) {
		console.warn("[SSE Debug] Non-JSON event received:", {
			event: evt,
			bytes: event.data.length,
		});
	}

	// Check SSE event name and JSON data's event_type field for terminal events
	// All events from executor are InterComEvent with event_type field
	const data = parsedData as Record<string, unknown> | null;
	const eventType = data?.event_type ?? data?.type;
	if (evt === "done" || evt === "completed" || eventType === "completed") {
		return "completed";
	}
	if (evt === "error" || eventType === "error") {
		return "error";
	}
	return evt;
}

/**
 * EventSource-based streaming for GET requests
 */
async function streamFetcherEventSource<T>(
	url: string,
	options: RequestInit | undefined,
	authHeader: Record<string, string>,
	profile: IProfile,
	auth: AuthContextProps | undefined,
	onMessage?: (data: T) => void,
): Promise<void> {
	let finished = false;

	await new Promise<void>((resolve, reject) => {
		let esRef: ReturnType<typeof createEventSource> | null = null;

		const closeAndResolve = () => {
			if (!finished) {
				finished = true;
				try {
					esRef?.close();
				} catch {}
				resolve();
			}
		};

		const closeAndReject = (error: Error) => {
			if (!finished) {
				finished = true;
				try {
					esRef?.close();
				} catch {}
				reject(error);
			}
		};

		esRef = createEventSource({
			url: url,
			fetch: (input, init) =>
				withHubAuth(profile, auth, (token) =>
					tauriFetch(input, {
						...init,
						headers: hubAuthHeaders(init?.headers, token),
					}),
				),
			// @ts-ignore
			headers: {
				Accept: "text/event-stream",
				...(options?.body ? { "Content-Type": "application/json" } : {}),
				...(options?.headers ?? {}),
				...(authHeader.Authorization
					? { Authorization: authHeader.Authorization }
					: {}),
			},
			method: options?.method ?? "GET",
			body: options?.body ? options.body : undefined,
			signal: options?.signal,
			onMessage: (message: EventSourceMessage) => {
				console.log("[SSE Debug] Received message:", message.event);
				const evt = message?.event ?? "message";
				const parsedData = tryParseJSON<T>(message.data);
				if (parsedData && onMessage) {
					onMessage(parsedData);
				} else {
					console.warn("Received non-JSON SSE data:", {
						event: evt,
						bytes: message.data.length,
					});
				}

				if (evt === "done" || evt === "completed") {
					closeAndResolve();
				}
				if (evt === "error") {
					closeAndReject(new Error("SSE stream error"));
				}
			},
			onConnect: () => {
				console.log(
					"[SSE Debug] Connected to SSE stream:",
					redactApiPathSecrets(url),
				);
			},
			onScheduleReconnect: (info) => {
				console.log(
					"[SSE Debug] Preventing reconnection attempt (delay would be:",
					info.delay,
					"ms)",
				);
				closeAndResolve();
			},
			onDisconnect: () => {
				console.log(
					"[SSE Debug] Disconnected from SSE stream:",
					redactApiPathSecrets(url),
				);
				closeAndResolve();
			},
			onError: (error: unknown) => {
				console.error("[SSE Debug] Stream error");
				closeAndReject(
					error instanceof Error ? error : new Error(String(error)),
				);
			},
		});
	});
}

// --- Dev-only request stats: count HTTP-plugin calls per normalized endpoint so
// we can see which backend endpoint dominates IPC traffic for online apps. Gated
// to development so no debug globals/overhead ship in production builds.
// In the app console: `__apiStats()` for a ranked list, `__apiStatsReset()` to clear.
const API_STATS_ENABLED = process.env.NODE_ENV !== "production";
const __apiCallStats = new Map<string, number>();
function normalizeApiPath(method: string, path: string): string {
	const base = (redactApiPathSecrets(path) ?? path)
		.replace(/[0-9a-f-]{16,}/gi, ":id")
		.replace(/\/\d+(?=\/|$)/g, "/:n");
	return `${method} ${base}`;
}
if (API_STATS_ENABLED && typeof window !== "undefined") {
	(window as unknown as Record<string, unknown>).__apiStats = () =>
		[...__apiCallStats.entries()]
			.sort((a, b) => b[1] - a[1])
			.map(([k, v]) => `${v}\t${k}`)
			.join("\n");
	(window as unknown as Record<string, unknown>).__apiStatsReset = () =>
		__apiCallStats.clear();
}

/**
 * A conditional read: `notModified` says the server confirmed the caller's cached copy is
 * current and deliberately sent no body, so `data` is absent without that being a failure.
 */
export interface IConditionalResponse<T> {
	readonly notModified: boolean;
	readonly data?: T;
	readonly etag?: string;
}

/**
 * The desktop talks to the API through the Tauri HTTP plugin, which has no HTTP cache of its
 * own — a revalidation only becomes a 304 if the request carries the tag explicitly. Payloads
 * that a device already stores locally (pages above all) use this to confirm freshness without
 * re-transferring the whole document.
 */
export async function fetcherConditional<T>(
	profile: IProfile,
	path: string,
	options: FetcherOptions | undefined,
	auth: AuthContextProps | undefined,
	etag?: string,
): Promise<IConditionalResponse<T>> {
	return requestJson<T>(profile, path, options, auth, etag);
}

export async function fetcher<T>(
	profile: IProfile,
	path: string,
	options?: FetcherOptions,
	auth?: AuthContextProps,
): Promise<T> {
	const { data } = await requestJson<T>(profile, path, options, auth);
	return data as T;
}

async function requestJson<T>(
	profile: IProfile,
	path: string,
	options?: FetcherOptions,
	auth?: AuthContextProps,
	ifNoneMatch?: string,
): Promise<IConditionalResponse<T>> {
	const scopedAuth = authForHub(profile, auth);
	ensureProtectedAppRouteAuth(path, scopedAuth, methodOf(options));
	if (API_STATS_ENABLED) {
		const statKey = normalizeApiPath(methodOf(options), path);
		__apiCallStats.set(statKey, (__apiCallStats.get(statKey) ?? 0) + 1);
	}
	const headers: HeadersInit = {
		[BOARD_FORMAT_HEADER]: String(CURRENT_BOARD_FORMAT_VERSION),
	};
	if (scopedAuth?.user?.access_token) {
		headers.Authorization = `Bearer ${scopedAuth?.user?.access_token}`;
	}
	if (ifNoneMatch) {
		headers["If-None-Match"] = ifNoneMatch;
	}

	// Check network status before attempting request
	if (typeof navigator !== "undefined" && !navigator.onLine) {
		const route = normalizeApiPath(methodOf(options), path);
		console.warn(`Network offline - request will use cache: ${route}`);
		throw new Error(`Network unavailable: ${route}`);
	}

	const url = constructUrl(profile, path);
	const route = normalizeApiPath(methodOf(options), path);
	if (API_STATS_ENABLED) console.log("[API DEBUG] Fetching route:", route);
	const { timeoutMs, signal, ...init } = options ?? {};
	const bodyBytes = typeof init.body === "string" ? init.body.length : 0;
	try {
		// The deadline spans the body read as well: `fetch_read_body` stalls on a
		// half-open socket exactly like `fetch_send` does.
		return await withRequestDeadline<IConditionalResponse<T>>(
			route,
			async (deadline) => {
				const response = await withHubAuth(profile, scopedAuth, (token) => {
					ensureProtectedAppRouteAuth(
						path,
						undefined,
						methodOf(options),
						token,
					);
					const requestHeaders = hubAuthHeaders(
						{
							"Content-Type": "application/json",
							...init.headers,
							...headers,
						},
						token,
					);
					return tauriFetch(url, {
						...init,
						headers: requestHeaders,
						keepalive: true,
						priority: "high",
						connectTimeout: DEFAULT_CONNECT_TIMEOUT_MS,
						signal: deadline.signal,
					});
				});

				if (API_STATS_ENABLED) {
					console.log("[API DEBUG] Response received:", {
						status: response.status,
						statusText: response.statusText,
					});
				}

				const responseEtag = response.headers.get("etag") ?? undefined;

				// Only a caller that offered a tag can interpret a 304; without one it would be an
				// unexpected empty success, so it keeps falling through to the error path below.
				if (response.status === 304 && ifNoneMatch) {
					return { notModified: true, etag: responseEtag ?? ifNoneMatch };
				}

				if (!response.ok) {
					const errorText = await response.text();
					const apiError = apiResponseError(response, errorText, path);
					console.error(
						`Error fetching ${route}:`,
						apiErrorDiagnostic(apiError),
					);
					throw apiError;
				}

				const text = await response.text();
				if (!text) return { notModified: false, etag: responseEtag };
				let data: T;
				try {
					data = JSON.parse(text) as T;
				} catch {
					data = text as T;
				}
				const upstreamError = upstreamFailureInSuccess(response, data, path);
				if (upstreamError) {
					console.error(
						`Error fetching ${route}:`,
						apiErrorDiagnostic(upstreamError),
					);
					throw upstreamError;
				}
				return { notModified: false, data, etag: responseEtag };
			},
			{
				timeoutMs:
					timeoutMs ??
					requestTimeoutMs(cleanApiPath(path), methodOf(options), bodyBytes),
				signal,
			},
		);
	} catch (error) {
		if (error instanceof ApiResponseError) throw error;
		console.groupCollapsed(`API Request: ${route}`);
		console.error(`Error fetching ${route}`, error);
		console.groupEnd();
		throw requestFailure(error, route);
	}
}

export async function post<T>(
	profile: IProfile,
	path: string,
	data?: unknown,
	auth?: AuthContextProps,
): Promise<T> {
	return fetcher<T>(
		profile,
		path,
		{
			method: "POST",
			body: data ? JSON.stringify(data) : undefined,
		},
		auth,
	);
}

/** POST JSON and read the response as binary, for routes that answer with a file. */
export async function postBlob(
	profile: IProfile,
	path: string,
	data: unknown,
	auth?: AuthContextProps,
): Promise<Blob> {
	const scopedAuth = authForHub(profile, auth);
	const route = normalizeApiPath("POST", path);
	const body = JSON.stringify(data);
	try {
		return await withRequestDeadline<Blob>(
			route,
			async (deadline) => {
				const response = await withHubAuth(profile, scopedAuth, (token) =>
					tauriFetch(constructUrl(profile, path), {
						method: "POST",
						body,
						headers: hubAuthHeaders(
							{
								"Content-Type": "application/json",
								[BOARD_FORMAT_HEADER]: String(CURRENT_BOARD_FORMAT_VERSION),
							},
							token,
						),
						connectTimeout: DEFAULT_CONNECT_TIMEOUT_MS,
						signal: deadline.signal,
					}),
				);
				if (!response.ok) {
					throw apiResponseError(response, await response.text(), path);
				}
				return response.blob();
			},
			{ timeoutMs: requestTimeoutMs(cleanApiPath(path), "POST", body.length) },
		);
	} catch (error) {
		if (error instanceof ApiResponseError) throw error;
		throw requestFailure(error, route);
	}
}

/** POST JSON and return the response once its headers arrive; the caller reads the body. */
export async function postStream(
	profile: IProfile,
	path: string,
	data: unknown,
	auth?: AuthContextProps,
	options?: { signal?: AbortSignal },
): Promise<Response> {
	const scopedAuth = authForHub(profile, auth);
	const route = normalizeApiPath("POST", path);
	const body = JSON.stringify(data);
	const controller = new AbortController();
	const caller = options?.signal;
	if (caller?.aborted) controller.abort();
	caller?.addEventListener("abort", () => controller.abort(), { once: true });
	try {
		return await withRequestDeadline<Response>(
			route,
			async (deadline) => {
				const response = await withHubAuth(profile, scopedAuth, (token) =>
					tauriFetch(constructUrl(profile, path), {
						method: "POST",
						body,
						headers: hubAuthHeaders(
							{
								"Content-Type": "application/json",
								[BOARD_FORMAT_HEADER]: String(CURRENT_BOARD_FORMAT_VERSION),
							},
							token,
						),
						connectTimeout: DEFAULT_CONNECT_TIMEOUT_MS,
						signal: deadline.signal,
					}),
				);
				if (!response.ok) {
					throw apiResponseError(response, await response.text(), path);
				}
				deadline.release();
				return response;
			},
			{ timeoutMs: STREAM_HEADER_TIMEOUT_MS, controller },
		);
	} catch (error) {
		if (error instanceof ApiResponseError) throw error;
		throw requestFailure(error, route);
	}
}

export async function get<T>(
	profile: IProfile,
	path: string,
	auth?: AuthContextProps,
): Promise<T> {
	return fetcher<T>(
		profile,
		path,
		{
			method: "GET",
		},
		auth,
	);
}

export async function put<T>(
	profile: IProfile,
	path: string,
	data?: unknown,
	auth?: AuthContextProps,
): Promise<T> {
	return fetcher<T>(
		profile,
		path,
		{
			method: "PUT",
			body: data ? JSON.stringify(data) : undefined,
		},
		auth,
	);
}

export async function del<T>(
	profile: IProfile,
	path: string,
	data?: unknown,
	auth?: AuthContextProps,
): Promise<T> {
	return fetcher<T>(
		profile,
		path,
		{
			method: "DELETE",
			body: data ? JSON.stringify(data) : undefined,
		},
		auth,
	);
}

export async function patch<T>(
	profile: IProfile,
	path: string,
	data?: unknown,
	auth?: AuthContextProps,
): Promise<T> {
	return fetcher<T>(
		profile,
		path,
		{
			method: "PATCH",
			body: data ? JSON.stringify(data) : undefined,
		},
		auth,
	);
}
