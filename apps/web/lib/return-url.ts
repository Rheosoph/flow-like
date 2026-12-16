const RETURN_URL_KEY = "flow-like-return-url";
const MAX_AGE_MS = 60 * 60 * 1000;

interface StoredReturnUrl {
	url: string;
	ts: number;
}

/** Accept only relative, same-origin destinations after sign-in. */
export function sanitizeReturnUrl(url: unknown): string | null {
	if (typeof url !== "string") return null;
	if (
		!url.startsWith("/") ||
		url.startsWith("//") ||
		/[\s\\]|\p{Cc}/u.test(url)
	)
		return null;
	try {
		const origin = "https://return.flow-like.invalid";
		const parsed = new URL(url, origin);
		// Dot-segment removal can expose a protocol-relative path in a value
		// such as /.//example.com. Never return that path to the router.
		if (parsed.origin !== origin || parsed.pathname.startsWith("//"))
			return null;
		// Returning to the login callback would replay an already consumed code.
		if (/^\/callback\/?$/.test(parsed.pathname)) return null;
		return url === "/" ? null : url;
	} catch {
		return null;
	}
}

const ONBOARDING_ROUTE = "/onboarding";
const ONBOARDING_NEXT_PARAM = "next";

export function isOnboardingPath(pathname: string): boolean {
	return pathname.replace(/\/$/, "") === ONBOARDING_ROUTE;
}

function onboardingDestination(url: unknown): string | null {
	const sanitized = sanitizeReturnUrl(url);
	if (!sanitized) return null;
	const { pathname } = new URL(sanitized, "https://return.flow-like.invalid");
	return isOnboardingPath(pathname) ? null : sanitized;
}

/** Onboarding that sends the user on to `destination` once they have a profile. */
export function onboardingHref(destination?: string | null): string {
	const next = onboardingDestination(destination);
	return next
		? `${ONBOARDING_ROUTE}?${ONBOARDING_NEXT_PARAM}=${encodeURIComponent(next)}`
		: ONBOARDING_ROUTE;
}

/** The destination an onboarding URL's query carries, if it is a safe local path. */
export function onboardingReturnUrl(search: string): string | null {
	return onboardingDestination(
		new URLSearchParams(search).get(ONBOARDING_NEXT_PARAM),
	);
}

export function currentRelativeUrl(): string | undefined {
	if (typeof window === "undefined") return undefined;
	return (
		sanitizeReturnUrl(
			window.location.pathname + window.location.search + window.location.hash,
		) ?? undefined
	);
}

export function saveReturnUrl(url: string): void {
	const sanitized = sanitizeReturnUrl(url);
	if (!sanitized) return;
	const record = JSON.stringify({
		url: sanitized,
		ts: Date.now(),
	} satisfies StoredReturnUrl);
	// Dual-write: localStorage survives cross-context mobile redirects,
	// sessionStorage is the fallback where localStorage is blocked.
	try {
		localStorage.setItem(RETURN_URL_KEY, record);
	} catch {}
	try {
		sessionStorage.setItem(RETURN_URL_KEY, record);
	} catch {}
}

function parseStored(raw: string | null): string | null {
	if (!raw) return null;
	try {
		const parsed = JSON.parse(raw) as Partial<StoredReturnUrl>;
		if (typeof parsed?.url === "string" && typeof parsed?.ts === "number") {
			if (Date.now() - parsed.ts > MAX_AGE_MS) return null;
			return sanitizeReturnUrl(parsed.url);
		}
		return null;
	} catch {
		// Legacy plain-string values predate the timestamped format.
		return sanitizeReturnUrl(raw);
	}
}

export function consumeReturnUrl(): string | null {
	let stored: string | null = null;
	try {
		stored = parseStored(sessionStorage.getItem(RETURN_URL_KEY));
	} catch {}
	if (!stored) {
		try {
			stored = parseStored(localStorage.getItem(RETURN_URL_KEY));
		} catch {}
	}
	clearReturnUrl();
	return stored;
}

export function clearReturnUrl(): void {
	try {
		localStorage.removeItem(RETURN_URL_KEY);
	} catch {}
	try {
		sessionStorage.removeItem(RETURN_URL_KEY);
	} catch {}
}
