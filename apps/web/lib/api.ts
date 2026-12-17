import type { IProfile } from "@flow-like/flow-like-ui";
import {
	ApiResponseError,
	apiErrorDiagnostic,
	apiResponseError,
	redactApiPathSecrets,
} from "@flow-like/flow-like-ui/lib/api-error";
import { getApiUrl } from "@flow-like/flow-like-ui/lib/api-url";
import { SignInRequiredError } from "@flow-like/flow-like-ui/lib/auth/sign-in-required";
import type { AuthContextProps } from "react-oidc-context";
import { reportUnauthorized } from "./auth-session";
import { fetchWithSession } from "./session-request";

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

function ensureProtectedAppRouteAuth(
	path: string,
	auth?: AuthContextProps,
	method = "GET",
): void {
	if (!isProtectedAppRoute(path, method)) return;
	if (auth?.user?.access_token) return;

	reportUnauthorized(auth, undefined);

	throw new SignInRequiredError(path);
}

export async function get<T>(
	profile: IProfile,
	path: string,
	auth?: AuthContextProps,
): Promise<T | undefined> {
	ensureProtectedAppRouteAuth(path, auth, "GET");
	const accessToken = auth?.user?.access_token;
	const authHeader: Record<string, string> = accessToken
		? { Authorization: `Bearer ${accessToken}` }
		: {};

	const url = constructUrl(profile, path);
	const response = await fetchWithSession(
		url,
		{
			method: "GET",
			headers: {
				"Content-Type": "application/json",
				...authHeader,
			},
		},
		auth,
	);

	if (!response.ok) {
		await response.text();
		console.error(`HTTP error: ${response.status}`);
		return undefined;
	}

	return (await response.json()) as T;
}

export async function post<T>(
	profile: IProfile,
	path: string,
	body?: unknown,
	auth?: AuthContextProps,
): Promise<T | undefined> {
	ensureProtectedAppRouteAuth(path, auth, "POST");
	const accessToken = auth?.user?.access_token;
	const authHeader: Record<string, string> = accessToken
		? { Authorization: `Bearer ${accessToken}` }
		: {};

	const url = constructUrl(profile, path);
	const response = await fetchWithSession(
		url,
		{
			method: "POST",
			headers: {
				"Content-Type": "application/json",
				...authHeader,
			},
			body: body ? JSON.stringify(body) : undefined,
		},
		auth,
	);

	if (!response.ok) {
		await response.text();
		console.error(`HTTP error: ${response.status}`);
		return undefined;
	}

	return (await response.json()) as T;
}

export async function put<T>(
	profile: IProfile,
	path: string,
	body?: unknown,
	auth?: AuthContextProps,
): Promise<T | undefined> {
	ensureProtectedAppRouteAuth(path, auth, "PUT");
	const accessToken = auth?.user?.access_token;
	const authHeader: Record<string, string> = accessToken
		? { Authorization: `Bearer ${accessToken}` }
		: {};

	const url = constructUrl(profile, path);
	const response = await fetchWithSession(
		url,
		{
			method: "PUT",
			headers: {
				"Content-Type": "application/json",
				...authHeader,
			},
			body: body ? JSON.stringify(body) : undefined,
		},
		auth,
	);

	if (!response.ok) {
		await response.text();
		console.error(`HTTP error: ${response.status}`);
		return undefined;
	}

	return (await response.json()) as T;
}

export async function del<T>(
	profile: IProfile,
	path: string,
	auth?: AuthContextProps,
): Promise<T | undefined> {
	ensureProtectedAppRouteAuth(path, auth, "DELETE");
	const accessToken = auth?.user?.access_token;
	const authHeader: Record<string, string> = accessToken
		? { Authorization: `Bearer ${accessToken}` }
		: {};

	const url = constructUrl(profile, path);
	const response = await fetchWithSession(
		url,
		{
			method: "DELETE",
			headers: {
				"Content-Type": "application/json",
				...authHeader,
			},
		},
		auth,
	);

	if (!response.ok) {
		await response.text();
		console.error(`HTTP error: ${response.status}`);
		return undefined;
	}

	return (await response.json()) as T;
}

const KEEPALIVE_BODY_LIMIT = 32_768;

// Browsers reject keepalive requests whose in-flight bodies exceed 64 KiB, and cannot size streamed or form bodies up front.
function fitsKeepalive(body: RequestInit["body"]): boolean {
	if (body == null) return true;
	if (typeof body !== "string" || body.length >= KEEPALIVE_BODY_LIMIT)
		return false;
	return new TextEncoder().encode(body).byteLength < KEEPALIVE_BODY_LIMIT;
}

export async function fetcher<T>(
	profile: IProfile,
	path: string,
	options?: RequestInit,
	auth?: AuthContextProps,
): Promise<T> {
	ensureProtectedAppRouteAuth(
		path,
		auth,
		(options?.method ?? "GET").toUpperCase(),
	);
	const accessToken = auth?.user?.access_token;
	const headers = new Headers({ "Content-Type": "application/json" });
	new Headers(options?.headers).forEach((value, key) =>
		headers.set(key, value),
	);
	if (accessToken && !headers.has("Authorization")) {
		headers.set("Authorization", `Bearer ${accessToken}`);
	}

	// Check network status before attempting request
	if (typeof navigator !== "undefined" && !navigator.onLine) {
		const safePath = redactApiPathSecrets(path);
		console.warn(`Network offline - request will use cache: ${safePath}`);
		throw new Error(`Network unavailable: ${safePath}`);
	}

	const url = constructUrl(profile, path);
	try {
		const response = await fetchWithSession(
			url,
			{
				...options,
				headers,
				keepalive: options?.keepalive ?? fitsKeepalive(options?.body),
			},
			auth,
		);

		if (!response.ok) {
			const errorText = await response.text();
			const error = apiResponseError(response, errorText, path);
			const safePath = redactApiPathSecrets(path);
			console.error(
				`API error ${response.status} for ${safePath}:`,
				apiErrorDiagnostic(error),
			);
			throw error;
		}

		return await response.json();
	} catch (error) {
		if (error instanceof ApiResponseError) throw error;
		console.error(`Error fetching ${redactApiPathSecrets(path)}`);
		throw error;
	}
}
