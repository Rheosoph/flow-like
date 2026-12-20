import type { IProfile, QueryClient } from "@flow-like/flow-like-ui";
import {
	apiErrorDiagnostic,
	apiResponseError,
	redactApiPathSecrets,
	upstreamFailureInSuccess,
} from "@flow-like/flow-like-ui/lib/api-error";
import { getApiOrigin, getApiUrl } from "@flow-like/flow-like-ui/lib/api-url";
import { SignInRequiredError } from "@flow-like/flow-like-ui/lib/auth/sign-in-required";
import {
	BOARD_FORMAT_HEADER,
	CURRENT_BOARD_FORMAT_VERSION,
} from "@flow-like/flow-like-ui/lib/board-format";
import {
	STREAM_HEADER_TIMEOUT_MS,
	requestTimeoutMs,
	withRequestDeadline,
} from "@flow-like/flow-like-ui/lib/request-deadline";
import type { AuthContextProps } from "react-oidc-context";
import { reportUnauthorized } from "../auth-session";
import { fetchWithSession } from "../session-request";

const PROTECTED_APP_ROUTE_SEGMENTS = new Set([
	"payments",
	"marketplace",
	"analytics",
	"api",
	"board",
	"comments",
	"connections",
	"data",
	"data-sources",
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

export interface WebBackendRef {
	profile?: IProfile;
	auth?: AuthContextProps;
	queryClient?: QueryClient;
	apiAccount?: { scope: string; id: string };
}

export function apiAccountScope(backend: WebBackendRef): string | undefined {
	const auth = backend.auth;
	if (
		!auth?.isAuthenticated ||
		!auth.user?.access_token ||
		!auth.user.profile.sub
	)
		return;
	return JSON.stringify([
		getApiOrigin(),
		auth.user.profile.iss,
		auth.user.profile.sub,
	]);
}

export function getApiAccountId(backend: WebBackendRef): string | undefined {
	const scope = apiAccountScope(backend);
	return scope && backend.apiAccount?.scope === scope
		? backend.apiAccount.id
		: undefined;
}

export function rememberApiAccountId(
	backend: WebBackendRef,
	scope: string | undefined,
	id: unknown,
): string {
	if (!scope || scope !== apiAccountScope(backend))
		throw new Error("Your account changed. Try again.");
	if (typeof id !== "string" || !id)
		throw new Error("The API returned no account identifier.");
	backend.apiAccount = { scope, id };
	return id;
}

export async function requireApiAccountId(
	backend: WebBackendRef,
): Promise<string> {
	const existing = getApiAccountId(backend);
	if (existing) return existing;
	const scope = apiAccountScope(backend);
	const info = await apiGet<{ id: string }>("user/info", backend.auth);
	return rememberApiAccountId(backend, scope, info.id);
}

export function getApiBaseUrl(): string {
	return getApiOrigin();
}

export function constructApiUrl(path: string): string {
	return getApiUrl(null, path);
}

function jsonStringify(value: unknown): string {
	return JSON.stringify(value, (_key, v) =>
		typeof v === "bigint" ? Number(v) : v,
	);
}

function cleanApiPath(path: string): string {
	return path
		.replace(/^\/+/, "")
		.replace(/^api\/v1\/+/, "")
		.split(/[?#]/, 1)[0];
}

function methodOf(options?: RequestInit): string {
	return (options?.method ?? "GET").toUpperCase();
}

function isProtectedAppRoute(path: string, method: string): boolean {
	const parts = cleanApiPath(path).split("/").filter(Boolean);
	if (parts[0] !== "apps" || parts.length < 2) return false;

	const appOrRoute = parts[1];
	if (appOrRoute === "search" || appOrRoute === "nodes") return false;
	if (appOrRoute === "new") return true;
	// `apps/fork/jobs/{job_id}` only ever returns the caller's own job, so the
	// token has to be on the request rather than renewed after a 401.
	if (appOrRoute === "fork" && parts[2] === "jobs") return true;

	if (parts.length === 2) return method !== "GET";

	const segment = parts[2];
	if (segment === "comments") return method !== "GET";
	if (segment === "fork" && parts[3] === "preview" && method === "GET") {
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

export function ensureProtectedAppRouteAuth(
	path: string,
	auth?: AuthContextProps,
	method = "GET",
): void {
	if (!isProtectedAppRoute(path, method)) return;
	if (auth?.user?.access_token) return;

	reportUnauthorized(auth, undefined);

	throw new SignInRequiredError(path);
}

/**
 * A conditional read: `notModified` says the hub confirmed the copy the caller named and
 * deliberately sent no body, so `data` is absent without that being a failure.
 */
export interface IConditionalResponse<T> {
	readonly notModified: boolean;
	readonly data?: T;
}

const requestHeaders = (
	options: RequestInit | undefined,
	auth: AuthContextProps | undefined,
	ifNoneMatch: string | undefined,
) => {
	const headers = new Headers({
		"Content-Type": "application/json",
		[BOARD_FORMAT_HEADER]: String(CURRENT_BOARD_FORMAT_VERSION),
	});
	const accessToken = auth?.user?.access_token;
	if (accessToken) {
		headers.set("Authorization", `Bearer ${accessToken}`);
	}
	new Headers(options?.headers).forEach((value, key) =>
		headers.set(key, value),
	);
	if (ifNoneMatch) headers.set("If-None-Match", ifNoneMatch);
	return headers;
};

/** The body of an answered request: parsed, or the failure the hub reported with it. */
const readAnswer = async (response: Response, path: string) => {
	const safePath = redactApiPathSecrets(path) ?? path;
	if (!response.ok) {
		const errorText = await response.text();
		const error = apiResponseError(response, errorText, path);
		console.error(
			`API error ${response.status} for ${safePath}:`,
			apiErrorDiagnostic(error),
		);
		throw error;
	}

	const text = await response.text();
	if (!text) return undefined;

	let data: unknown;
	try {
		data = JSON.parse(text);
	} catch {
		data = text;
	}
	const upstreamError = upstreamFailureInSuccess(response, data, path);
	if (upstreamError) {
		console.error(
			`API error for ${safePath}:`,
			apiErrorDiagnostic(upstreamError),
		);
		throw upstreamError;
	}
	return data;
};

async function requestJson<T>(
	path: string,
	options?: RequestInit,
	auth?: AuthContextProps,
	ifNoneMatch?: string,
): Promise<IConditionalResponse<T>> {
	const method = methodOf(options);
	ensureProtectedAppRouteAuth(path, auth, method);
	const headers = requestHeaders(options, auth, ifNoneMatch);

	const url = constructApiUrl(path);
	const { signal, ...init } = options ?? {};
	const bodyBytes = typeof init.body === "string" ? init.body.length : 0;
	// The deadline spans the body read too: a stalled body parks the caller as
	// surely as stalled headers do.
	return withRequestDeadline<IConditionalResponse<T>>(
		redactApiPathSecrets(path) ?? path,
		async (deadline) => {
			const response = await fetchWithSession(
				url,
				{
					...init,
					headers,
					signal: deadline.signal,
				},
				auth,
			);

			// Only a caller that named a copy can interpret a 304; without one it would be an
			// unexpected empty answer, so it falls through to the error path.
			if (response.status === 304 && ifNoneMatch) {
				return { notModified: true };
			}
			const data = (await readAnswer(response, path)) as T | undefined;
			return { notModified: false, data };
		},
		{
			timeoutMs: requestTimeoutMs(cleanApiPath(path), method, bodyBytes),
			signal,
		},
	);
}

export async function apiFetch<T>(
	path: string,
	options?: RequestInit,
	auth?: AuthContextProps,
): Promise<T> {
	const { data } = await requestJson<T>(path, options, auth);
	return data as T;
}

/**
 * A read that names the copy the caller holds. Because the page sets `If-None-Match` itself,
 * the browser hands the hub's 304 through instead of answering from its own cache, and the
 * caller can keep what it already decoded.
 */
export async function apiGetConditional<T>(
	path: string,
	auth?: AuthContextProps,
	etag?: string,
): Promise<IConditionalResponse<T>> {
	return requestJson<T>(path, { method: "GET" }, auth, etag);
}

export async function apiGet<T>(
	path: string,
	auth?: AuthContextProps,
	options?: RequestInit,
): Promise<T> {
	return apiFetch<T>(path, { ...options, method: "GET" }, auth);
}

export async function apiPost<T>(
	path: string,
	body?: unknown,
	auth?: AuthContextProps,
): Promise<T> {
	return apiFetch<T>(
		path,
		{
			method: "POST",
			body: body ? jsonStringify(body) : undefined,
		},
		auth,
	);
}

export async function apiPut<T>(
	path: string,
	body?: unknown,
	auth?: AuthContextProps,
): Promise<T> {
	return apiFetch<T>(
		path,
		{
			method: "PUT",
			body: body ? jsonStringify(body) : undefined,
		},
		auth,
	);
}

export async function apiPatch<T>(
	path: string,
	body?: unknown,
	auth?: AuthContextProps,
): Promise<T> {
	return apiFetch<T>(
		path,
		{
			method: "PATCH",
			body: body ? jsonStringify(body) : undefined,
		},
		auth,
	);
}

export async function apiDelete<T>(
	path: string,
	auth?: AuthContextProps,
	body?: unknown,
): Promise<T> {
	return apiFetch<T>(
		path,
		{
			method: "DELETE",
			...(body
				? {
						headers: { "Content-Type": "application/json" },
						body: JSON.stringify(body),
					}
				: {}),
		},
		auth,
	);
}

export async function apiPostBlob(
	path: string,
	body: unknown,
	auth?: AuthContextProps,
): Promise<Blob> {
	const accessToken = auth?.user?.access_token;
	const headers = new Headers({ "Content-Type": "application/json" });
	if (accessToken) {
		headers.set("Authorization", `Bearer ${accessToken}`);
	}
	const payload = jsonStringify(body);
	const safePath = redactApiPathSecrets(path) ?? path;
	return withRequestDeadline<Blob>(
		safePath,
		async (deadline) => {
			const response = await fetchWithSession(
				constructApiUrl(path),
				{
					method: "POST",
					body: payload,
					headers,
					signal: deadline.signal,
				},
				auth,
			);
			if (!response.ok) {
				throw apiResponseError(response, await response.text(), path);
			}
			return response.blob();
		},
		{ timeoutMs: requestTimeoutMs(cleanApiPath(path), "POST", payload.length) },
	);
}

/** POST whose response body is read by the caller; only the headers are bounded by a deadline. */
export async function apiPostStream(
	path: string,
	body: unknown,
	auth?: AuthContextProps,
	options?: { signal?: AbortSignal },
): Promise<Response> {
	const accessToken = auth?.user?.access_token;
	const headers = new Headers({ "Content-Type": "application/json" });
	if (accessToken) {
		headers.set("Authorization", `Bearer ${accessToken}`);
	}
	const payload = jsonStringify(body);
	const safePath = redactApiPathSecrets(path) ?? path;
	const controller = new AbortController();
	const caller = options?.signal;
	if (caller?.aborted) controller.abort();
	caller?.addEventListener("abort", () => controller.abort(), { once: true });
	return withRequestDeadline<Response>(
		safePath,
		async (deadline) => {
			const response = await fetchWithSession(
				constructApiUrl(path),
				{
					method: "POST",
					body: payload,
					headers,
					signal: deadline.signal,
				},
				auth,
			);
			if (!response.ok) {
				throw apiResponseError(response, await response.text(), path);
			}
			deadline.release();
			return response;
		},
		{ timeoutMs: STREAM_HEADER_TIMEOUT_MS, controller },
	);
}
