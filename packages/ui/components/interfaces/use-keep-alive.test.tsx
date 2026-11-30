import { afterEach, beforeAll, describe, expect, mock, test } from "bun:test";
import { Window } from "happy-dom";
import { AppRouterContext } from "next/dist/shared/lib/app-router-context.shared-runtime";
import {
	PathnameContext,
	SearchParamsContext,
} from "next/dist/shared/lib/hooks-client-context.shared-runtime";
import { usePathname, useSearchParams } from "next/navigation";
import {
	type ReactNode,
	act,
	useContext,
	useEffect,
	useLayoutEffect,
} from "react";
import { type Root, createRoot } from "react-dom/client";
import { AuthContext } from "react-oidc-context";
import { useClientRouter } from "../../lib/client-navigation";
import type { RouteLocation } from "../../lib/pinned-route-location";
import { useSetQueryParams } from "../../lib/set-query-params";
import type * as KeepAlive from "./use-keep-alive";

let keepAlive: typeof KeepAlive;
let dom: Window;

beforeAll(async () => {
	dom = new Window({ url: "https://app.test/" });
	Object.assign(globalThis, {
		document: dom.document,
		HTMLElement: dom.HTMLElement,
		Node: dom.Node,
		navigator: dom.navigator,
		requestAnimationFrame: dom.requestAnimationFrame.bind(dom),
		cancelAnimationFrame: dom.cancelAnimationFrame.bind(dom),
		window: dom,
		IS_REACT_ACT_ENVIRONMENT: true,
	});
	keepAlive = await import("./use-keep-alive");
});

const at = (href: string): RouteLocation => {
	const url = new URL(href, "https://app.test");
	return { pathname: url.pathname, searchParams: url.searchParams };
};

describe("kept apps", () => {
	test("an app opened under /use is kept and other routes leave the list alone", () => {
		const { reconcileKeptApps, keptAppId } = keepAlive;
		const opened = at("/use?id=a");
		const kept = reconcileKeptApps([], "user", opened);
		expect(kept.map((app) => app.appId)).toEqual(["a"]);
		expect(reconcileKeptApps(kept, "user", opened)).toBe(kept);
		expect(reconcileKeptApps(kept, "user", at("/library"))).toBe(kept);
		expect(keptAppId(at("/use/orders?id=a"))).toBe("a");
		expect(keptAppId(at("/user?id=a"))).toBeNull();
		expect(keptAppId(at("/use"))).toBeNull();
	});

	test("revisiting an app never reorders the list", () => {
		const { reconcileKeptApps } = keepAlive;
		let kept = reconcileKeptApps([], "user", at("/use?id=a"));
		kept = reconcileKeptApps(kept, "user", at("/use?id=b"));
		const moved = at("/use?id=a&route=%2Forders");
		kept = reconcileKeptApps(kept, "user", moved);
		expect(kept.map((app) => app.appId)).toEqual(["a", "b"]);
		expect(kept[0]?.location).toBe(moved);
		expect(kept[0]?.usedAt).toBeGreaterThan(kept[1]?.usedAt ?? 0);
	});

	test("the app shown longest ago makes room for a new one", () => {
		const { reconcileKeptApps, MAX_KEPT_APPS } = keepAlive;
		let kept: readonly KeepAlive.KeptApp[] = [];
		for (let index = 0; index < MAX_KEPT_APPS; index++)
			kept = reconcileKeptApps(kept, "user", at(`/use?id=app-${index}`));
		kept = reconcileKeptApps(kept, "user", at("/use?id=app-0"));
		kept = reconcileKeptApps(kept, "user", at("/use?id=new"));
		expect(kept.map((app) => app.appId)).toEqual([
			"app-0",
			...Array.from(
				{ length: MAX_KEPT_APPS - 2 },
				(_, index) => `app-${index + 2}`,
			),
			"new",
		]);
	});

	test("another account keeps nothing and a crashed app is not opened again", () => {
		const { reconcileKeptApps } = keepAlive;
		const kept = reconcileKeptApps([], "user", at("/use?id=a"));
		expect(reconcileKeptApps(kept, "other", at("/library"))).toEqual([]);
		expect(reconcileKeptApps([], "user", at("/use?id=a"), "a")).toEqual([]);
	});

	test("only a path inside the same app is applied after parking", () => {
		const { isOwnAppHref } = keepAlive;
		expect(isOwnAppHref("/use?id=a&route=%2Forders", "a")).toBe(true);
		expect(isOwnAppHref("/use/orders?id=a", "a")).toBe(true);
		expect(isOwnAppHref("/use?id=b", "a")).toBe(false);
		expect(isOwnAppHref("/store?id=a", "a")).toBe(false);
		expect(isOwnAppHref("?eventId=chat", "a")).toBe(false);
		expect(isOwnAppHref("//other.test/use?id=a", "a")).toBe(false);
		expect(isOwnAppHref("https://other.test/use?id=a", "a")).toBe(false);
	});
});

describe("keep-alive host", () => {
	let root: Root | null = null;
	let host: HTMLElement | null = null;
	const native = {
		push: mock((_href: string) => {}),
		replace: mock((_href: string) => {}),
		back: mock(() => {}),
		forward: mock(() => {}),
		refresh: mock(() => {}),
		prefetch: mock(() => {}),
		experimental_gesturePush: mock(() => {}),
		bfcacheId: "keep-alive",
	};
	const mounts = new Map<string, number>();
	const unmounts = new Map<string, number>();
	const seen = new Map<string, { path: string; search: string }>();
	const routers = new Map<string, ReturnType<typeof useClientRouter>>();
	const queryWriters = new Map<string, ReturnType<typeof useSetQueryParams>>();
	let surface = true;
	let crash: string | null = null;

	afterEach(async () => {
		await act(async () => root?.unmount());
		root = null;
		host?.remove();
		host = null;
		mounts.clear();
		unmounts.clear();
		seen.clear();
		routers.clear();
		queryWriters.clear();
		native.push.mockClear();
		native.replace.mockClear();
		surface = true;
		crash = null;
		dom.document.body.style.pointerEvents = "";
		for (const dialog of dom.document.querySelectorAll('[role="dialog"]'))
			dialog.remove();
	});

	function Runtime({ active }: { active: boolean }) {
		const pathname = usePathname();
		const searchParams = useSearchParams();
		const appId = searchParams.get("id") ?? "";
		if (crash === appId) throw new Error(`crash ${appId}`);
		seen.set(appId, { path: pathname, search: searchParams.toString() });
		routers.set(appId, useClientRouter());
		queryWriters.set(appId, useSetQueryParams());
		useEffect(() => {
			mounts.set(appId, (mounts.get(appId) ?? 0) + 1);
			return () => {
				unmounts.set(appId, (unmounts.get(appId) ?? 0) + 1);
			};
		}, [appId]);
		return (
			<div
				data-runtime={appId}
				data-active={String(active)}
				{...(surface ? { "data-flowpilot-page-event-id": "event" } : {})}
			/>
		);
	}

	function UseRoute() {
		const claim = useContext(keepAlive.UseKeepAliveContext)?.claim;
		useLayoutEffect(() => {
			claim?.(({ active }) => <Runtime active={active} />);
		}, [claim]);
		return null;
	}

	function Frame({
		location,
		sub,
		children,
	}: { location: RouteLocation; sub: string; children: ReactNode }) {
		return (
			<AuthContext.Provider value={{ user: { profile: { sub } } } as never}>
				<AppRouterContext.Provider value={native as never}>
					<PathnameContext.Provider value={location.pathname}>
						<SearchParamsContext.Provider value={location.searchParams}>
							<keepAlive.UseKeepAliveHost>
								{children}
							</keepAlive.UseKeepAliveHost>
						</SearchParamsContext.Provider>
					</PathnameContext.Provider>
				</AppRouterContext.Provider>
			</AuthContext.Provider>
		);
	}

	function Shell({ location, sub }: { location: RouteLocation; sub: string }) {
		return (
			<Frame location={location} sub={sub}>
				{location.pathname === "/use" ? (
					<UseRoute />
				) : (
					<div data-route={location.pathname} />
				)}
			</Frame>
		);
	}

	function mount() {
		host = dom.document.createElement("div") as unknown as HTMLElement;
		dom.document.body.appendChild(host as never);
		// A crash is reported by the host under test; React need not print it as well.
		root = createRoot(host, { onCaughtError: () => {} });
	}

	async function open(href: string, sub = "user") {
		if (!root) mount();
		await act(async () =>
			root?.render(<Shell location={at(href)} sub={sub} />),
		);
	}

	const layerOf = (appId: string) =>
		host
			?.querySelector(`[data-runtime="${appId}"]`)
			?.closest("[data-use-keep-alive]") ?? null;

	test("a page stays mounted behind another route and reads its own address", async () => {
		await open("/use?id=a&appQuery=tab%3Done");
		expect(mounts.get("a")).toBe(1);
		expect(layerOf("a")?.getAttribute("data-use-keep-alive")).toBe("active");

		await open("/library?filter=mine");
		expect(host?.querySelector('[data-route="/library"]')).not.toBeNull();
		expect(mounts.get("a")).toBe(1);
		expect(unmounts.get("a")).toBeUndefined();
		const parked = layerOf("a");
		expect(parked?.getAttribute("data-use-keep-alive")).toBe("parked");
		expect(parked?.getAttribute("aria-hidden")).toBe("true");
		expect(parked?.hasAttribute("inert")).toBe(true);
		expect(
			host?.querySelector('[data-runtime="a"]')?.getAttribute("data-active"),
		).toBe("false");
		expect(seen.get("a")).toEqual({
			path: "/use",
			search: "id=a&appQuery=tab%3Done",
		});

		await open("/use?id=a&appQuery=tab%3Done");
		expect(mounts.get("a")).toBe(1);
		expect(layerOf("a")).toBe(parked);
		expect(layerOf("a")?.getAttribute("data-use-keep-alive")).toBe("active");
	});

	test("a parked page cannot move the user and resumes its own navigation later", async () => {
		await open("/use?id=a");
		await open("/library");
		routers.get("a")?.push("/store?id=a");
		routers.get("a")?.replace("/use?id=a&route=%2Fdone");
		queryWriters.get("a")?.("eventId", "chat");
		expect(native.push).not.toHaveBeenCalled();
		expect(native.replace).not.toHaveBeenCalled();

		await open("/use?id=a");
		expect(native.replace).toHaveBeenCalledTimes(1);
		expect(native.replace.mock.calls[0]?.[0]).toBe("/use?id=a&route=%2Fdone");
		expect(native.push).not.toHaveBeenCalled();
		routers.get("a")?.push("/store?id=a");
		expect(native.push).toHaveBeenCalledTimes(1);
	});

	test("opening other apps keeps earlier ones in place until there are too many", async () => {
		const ids = Array.from(
			{ length: keepAlive.MAX_KEPT_APPS + 1 },
			(_, index) => `app-${index}`,
		);
		for (const id of ids.slice(0, -1)) await open(`/use?id=${id}`);
		const order = () =>
			[...(host?.querySelectorAll("[data-runtime]") ?? [])].map((element) =>
				element.getAttribute("data-runtime"),
			);
		expect(order()).toEqual(ids.slice(0, -1));

		// A layer that is inserted again while attached was moved, which reloads its frames.
		const container = host as HTMLElement;
		const moved: Node[] = [];
		const insertBefore = container.insertBefore.bind(container);
		const appendChild = container.appendChild.bind(container);
		container.insertBefore = ((node: Node, before: Node | null) => {
			if (node.isConnected) moved.push(node);
			return insertBefore(node, before);
		}) as typeof container.insertBefore;
		container.appendChild = ((node: Node) => {
			if (node.isConnected) moved.push(node);
			return appendChild(node);
		}) as typeof container.appendChild;

		await open(`/use?id=${ids[0]}`);
		expect(order()).toEqual(ids.slice(0, -1));
		expect(mounts.get(ids[0] as string)).toBe(1);

		await open(`/use?id=${ids.at(-1)}`);
		expect(order()).toEqual([ids[0], ...ids.slice(2)]);
		expect(unmounts.get(ids[1] as string)).toBe(1);
		await open("/library");
		await open(`/use?id=${ids[2]}`);
		expect(moved).toEqual([]);
	});

	test("an interface without a page surface leaves with its route", async () => {
		surface = false;
		await open("/use?id=chat");
		await open("/library");
		expect(unmounts.get("chat")).toBe(1);
		expect(host?.querySelector("[data-use-keep-alive]")).toBeNull();
	});

	test("a page left under an open modal is not kept", async () => {
		await open("/use?id=a");
		const dialog = dom.document.createElement("div");
		dialog.setAttribute("role", "dialog");
		dialog.setAttribute("data-state", "open");
		dom.document.body.appendChild(dialog);
		dom.document.body.style.pointerEvents = "none";
		await open("/library");
		expect(unmounts.get("a")).toBe(1);
	});

	test("another account does not inherit the pages of the previous one", async () => {
		await open("/use?id=a");
		await open("/library");
		expect(layerOf("a")).not.toBeNull();
		await open("/library", "other");
		expect(unmounts.get("a")).toBe(1);
		expect(host?.querySelector("[data-use-keep-alive]")).toBeNull();
	});

	test("a crash unmounts the page and reaches the route that asked for it", async () => {
		const failures: unknown[] = [];
		function Reporter() {
			const failure = useContext(keepAlive.UseKeepAliveContext)?.failure;
			if (failure) failures.push(failure.error);
			return null;
		}
		mount();
		crash = "a";
		const error = console.error;
		console.error = () => {};
		try {
			await act(async () =>
				root?.render(
					<Frame location={at("/use?id=a")} sub="user">
						<UseRoute />
						<Reporter />
					</Frame>,
				),
			);
		} finally {
			console.error = error;
		}
		expect(String(failures.at(-1))).toContain("crash a");
		expect(host?.querySelector("[data-use-keep-alive]")).toBeNull();
	});
});
