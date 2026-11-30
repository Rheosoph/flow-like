"use client";

import { useRouter } from "next/navigation";
import {
	Component,
	type ReactNode,
	Suspense,
	createContext,
	useCallback,
	useContext,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useAuth } from "react-oidc-context";
import { getApiOrigin } from "../../lib/api-url";
import {
	type ClientNavigation,
	ClientNavigationContext,
} from "../../lib/client-navigation";
import {
	PinnedRouteLocation,
	type RouteLocation,
	useRouteLocation,
} from "../../lib/pinned-route-location";
import { QueryParamScopeContext } from "../../lib/set-query-params";
import { isUsePathname } from "../../lib/use-route-url";
import { cn } from "../../lib/utils";
import { useBackend } from "../../state/backend-state";

/** Apps whose page stays mounted after the user moved to another part of the product. */
export const MAX_KEPT_APPS = 3;

/** A page left for longer than this opens fresh, so it cannot show data from hours ago. */
export const PARKED_APP_TTL_MS = 30 * 60_000;

/** Marks the page surface in the DOM; only an app showing one is kept. */
export const KEPT_SURFACE_SELECTOR = "[data-flowpilot-page-event-id]";

const OPEN_MODAL_SELECTOR =
	'[role="dialog"][data-state="open"], [role="alertdialog"][data-state="open"]';

export interface UseRuntimeState {
	/** False while the app is kept mounted behind another route. */
	readonly active: boolean;
}

export type UseRuntimeRenderer = (state: UseRuntimeState) => ReactNode;

export interface KeptApp {
	readonly appId: string;
	/** Account, hub and profile the app was opened under. */
	readonly scope: string;
	/** The address the app last showed; a parked app keeps reading it. */
	readonly location: RouteLocation;
	/** Larger means shown more recently. */
	readonly usedAt: number;
}

export interface KeptAppFailure {
	readonly appId: string;
	readonly error: unknown;
}

interface UseKeepAliveHostValue {
	/** Hands the host what to render for an app; it outlives the route that called it. */
	readonly claim: (renderer: UseRuntimeRenderer) => void;
	/** The app on screen crashed while rendering. */
	readonly failure: KeptAppFailure | null;
	readonly retry: (failure: KeptAppFailure) => void;
}

export const UseKeepAliveContext = createContext<UseKeepAliveHostValue | null>(
	null,
);

/** The app a `/use` address shows, or null on any other route. */
export function keptAppId(location: RouteLocation | null): string | null {
	if (!location || !isUsePathname(location.pathname)) return null;
	return location.searchParams.get("id") || null;
}

/**
 * The kept apps after the router moved to `location`. The array keeps its order: React moves
 * the DOM of a reordered child, and a moved iframe loads its document again.
 */
export function reconcileKeptApps(
	kept: readonly KeptApp[],
	scope: string,
	location: RouteLocation | null,
	blockedAppId: string | null = null,
): readonly KeptApp[] {
	const scoped = kept.every((app) => app.scope === scope)
		? kept
		: kept.filter((app) => app.scope === scope);
	const appId = keptAppId(location);
	if (!location || !appId || appId === blockedAppId) return scoped;

	const newest = scoped.reduce((max, app) => Math.max(max, app.usedAt), 0);
	const existing = scoped.find((app) => app.appId === appId);
	if (existing) {
		if (existing.location === location && existing.usedAt === newest)
			return scoped;
		return scoped.map((app) =>
			app === existing ? { ...app, location, usedAt: newest + 1 } : app,
		);
	}

	const next = [...scoped, { appId, scope, location, usedAt: newest + 1 }];
	if (next.length <= MAX_KEPT_APPS) return next;
	const oldest = next.reduce((a, b) => (b.usedAt < a.usedAt ? b : a));
	return next.filter((app) => app !== oldest);
}

/**
 * Whether a page that asks to navigate while parked may have that navigation applied once it
 * is shown again: only a destination inside its own app, written as a path of this product.
 */
export function isOwnAppHref(href: string, appId: string): boolean {
	if (!href.startsWith("/") || href.startsWith("//")) return false;
	try {
		const url = new URL(href, "https://app.invalid");
		return isUsePathname(url.pathname) && url.searchParams.get("id") === appId;
	} catch {
		return false;
	}
}

/** A modal that stays open would cover the next route and keep the document locked. */
function hasOpenModal(): boolean {
	return (
		document.body.style.pointerEvents === "none" &&
		document.querySelector(OPEN_MODAL_SELECTOR) !== null
	);
}

function useKeepAliveScope(): string {
	const auth = useAuth();
	const backend = useBackend();
	return JSON.stringify([
		auth?.user?.profile?.sub ?? "anonymous",
		getApiOrigin(backend.profile),
		backend.profile?.id ?? "",
	]);
}

const NO_QUERY_WRITE = () => {};

/**
 * A parked page still finishes the runs it started, and those may ask to navigate. The request
 * must not move the user away from the route they are on: one that stays inside the app waits
 * until the page is shown again, anything else is dropped.
 */
function KeptAppNavigation({
	app,
	parked,
	children,
}: Readonly<{ app: KeptApp; parked: boolean; children: ReactNode }>) {
	const outer = useContext(ClientNavigationContext);
	const outerScope = useContext(QueryParamScopeContext);
	const router = useRouter();
	const parkedRef = useRef(parked);
	parkedRef.current = parked;
	const deferred = useRef<(() => void) | null>(null);
	const appId = app.appId;

	const navigation = useMemo<ClientNavigation>(() => {
		const go: ClientNavigation["navigate"] = (href, replace, options) => {
			if (outer) outer.navigate(href, replace, options);
			else router[replace ? "replace" : "push"](href, options);
		};
		return {
			href: (value) => outer?.href(value) ?? value,
			navigate: (href, replace, options) => {
				if (!parkedRef.current) {
					go(href, replace, options);
					return;
				}
				if (isOwnAppHref(href, appId))
					deferred.current = () => go(href, replace, options);
			},
		};
	}, [outer, router, appId]);

	useEffect(() => {
		if (parked) return;
		const navigate = deferred.current;
		deferred.current = null;
		navigate?.();
	}, [parked]);

	const search = app.location.searchParams.toString();
	const queryScope = useMemo(
		() => (parked ? { search, set: NO_QUERY_WRITE } : outerScope),
		[parked, search, outerScope],
	);

	return (
		<ClientNavigationContext.Provider value={navigation}>
			<QueryParamScopeContext.Provider value={queryScope}>
				{children}
			</QueryParamScopeContext.Provider>
		</ClientNavigationContext.Provider>
	);
}

class KeptAppBoundary extends Component<
	{ onError: (error: unknown) => void; children: ReactNode },
	{ failed: boolean }
> {
	state = { failed: false };

	static getDerivedStateFromError() {
		return { failed: true };
	}

	componentDidCatch(error: unknown) {
		this.props.onError(error);
	}

	render() {
		return this.state.failed ? null : this.props.children;
	}
}

function KeptAppLayer({
	app,
	active,
	renderer,
	onLayer,
	onError,
}: Readonly<{
	app: KeptApp;
	active: boolean;
	renderer: UseRuntimeRenderer;
	onLayer: (appId: string, element: HTMLDivElement | null) => void;
	onError: (appId: string, error: unknown) => void;
}>) {
	const appId = app.appId;
	const setLayer = useCallback(
		(element: HTMLDivElement | null) => onLayer(appId, element),
		[appId, onLayer],
	);
	const fail = useCallback(
		(error: unknown) => onError(appId, error),
		[appId, onError],
	);
	return (
		<div
			ref={setLayer}
			data-use-keep-alive={active ? "active" : "parked"}
			aria-hidden={!active || undefined}
			inert={!active || undefined}
			// Parked, the layer keeps its size and its place in the document: a page that is
			// resized or moved lays itself out again, and its widget frames load again.
			className={cn(
				"flex min-h-0 flex-col overflow-hidden",
				active
					? "h-full w-full flex-1"
					: "pointer-events-none invisible absolute inset-0 opacity-0",
			)}
		>
			<PinnedRouteLocation location={app.location}>
				<KeptAppNavigation app={app} parked={!active}>
					<KeptAppBoundary onError={fail}>
						<Suspense fallback={null}>{renderer({ active })}</Suspense>
					</KeptAppBoundary>
				</KeptAppNavigation>
			</PinnedRouteLocation>
		</div>
	);
}

const NO_APPS: readonly KeptApp[] = [];

/**
 * Keeps the app pages the user opened mounted while they visit another part of the product,
 * so coming back shows the page as it was left instead of loading it, its workflows and its
 * widgets again. Mount it once around the routed content; the `/use` route hands over what to
 * render through `UseKeepAliveContext`.
 */
export function UseKeepAliveHost({
	children,
}: Readonly<{ children: ReactNode }>) {
	const location = useRouteLocation();
	const scope = useKeepAliveScope();
	const [renderer, setRenderer] = useState<UseRuntimeRenderer | null>(null);
	const [kept, setKept] = useState(NO_APPS);
	const [failure, setFailure] = useState<KeptAppFailure | null>(null);

	const liveAppId = keptAppId(location);
	if (failure && failure.appId !== liveAppId) setFailure(null);
	const apps = reconcileKeptApps(kept, scope, location, failure?.appId ?? null);
	if (apps !== kept) setKept(apps);

	const layers = useRef(new Map<string, HTMLDivElement>());
	const onLayer = useCallback(
		(appId: string, element: HTMLDivElement | null) => {
			if (element) layers.current.set(appId, element);
			else layers.current.delete(appId);
		},
		[],
	);

	// Only a page surface is kept, and only without a modal over it. Everything else leaves
	// the way it always did: unmounted with its route.
	const shownAppId = useRef<string | null>(null);
	useLayoutEffect(() => {
		const left = shownAppId.current;
		shownAppId.current = liveAppId;
		if (!left || left === liveAppId) return;
		const layer = layers.current.get(left);
		if (layer?.querySelector(KEPT_SURFACE_SELECTOR) && !hasOpenModal()) return;
		setKept((current) => current.filter((app) => app.appId !== left));
	}, [liveAppId]);

	const parkedSince = useRef(new Map<string, number>());
	useEffect(() => {
		const since = parkedSince.current;
		const now = Date.now();
		for (const appId of [...since.keys()]) {
			if (appId === liveAppId || !apps.some((app) => app.appId === appId))
				since.delete(appId);
		}
		for (const app of apps) {
			if (app.appId !== liveAppId && !since.has(app.appId))
				since.set(app.appId, now);
		}
		if (since.size === 0) return;
		const expired = (appId: string, at: number) => {
			const parkedAt = since.get(appId);
			return parkedAt !== undefined && at - parkedAt >= PARKED_APP_TTL_MS;
		};
		const due = Math.min(...since.values()) + PARKED_APP_TTL_MS - now;
		const timer = setTimeout(
			() => {
				const at = Date.now();
				setKept((current) =>
					current.some((app) => expired(app.appId, at))
						? current.filter((app) => !expired(app.appId, at))
						: current,
				);
			},
			Math.max(0, due),
		);
		return () => clearTimeout(timer);
	}, [apps, liveAppId]);

	const claim = useCallback(
		(next: UseRuntimeRenderer) => setRenderer(() => next),
		[],
	);
	const retry = useCallback(
		(failed: KeptAppFailure) =>
			setFailure((current) => (current === failed ? null : current)),
		[],
	);
	const onError = useCallback((appId: string, error: unknown) => {
		console.error("[UseKeepAlive] App page crashed while rendering", error);
		setFailure({ appId, error });
		setKept((current) => current.filter((app) => app.appId !== appId));
	}, []);
	const host = useMemo(
		() => ({ claim, failure, retry }),
		[claim, failure, retry],
	);

	return (
		<UseKeepAliveContext.Provider value={host}>
			{renderer
				? apps.map((app) => (
						<KeptAppLayer
							key={`${app.scope}:${app.appId}`}
							app={app}
							active={app.appId === liveAppId}
							renderer={renderer}
							onLayer={onLayer}
							onError={onError}
						/>
					))
				: null}
			{children}
		</UseKeepAliveContext.Provider>
	);
}
