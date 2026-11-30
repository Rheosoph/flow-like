import {
	afterAll,
	afterEach,
	beforeAll,
	describe,
	expect,
	mock,
	test,
} from "bun:test";
import { Window } from "happy-dom";
import { AppRouterContext } from "next/dist/shared/lib/app-router-context.shared-runtime";
import {
	PathnameContext,
	SearchParamsContext,
} from "next/dist/shared/lib/hooks-client-context.shared-runtime";
import { Component, type ReactNode, act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { AuthContext } from "react-oidc-context";
import type { RouteLocation } from "../../lib/pinned-route-location";
import type * as KeepAlive from "./use-keep-alive";
import type * as UsePageContentModule from "./use-page-content";
import type * as UseRoute from "./use-route-page";

type ContentProps = UsePageContentModule.UsePageContentProps;

// bun keeps a module mock for every later file in the process, so the real module is captured
// first and put back in afterAll.
const actualContent = { ...(await import("./use-page-content")) };
const rendered: ContentProps[] = [];
let mounts = 0;
let crash = false;

let keepAlive: typeof KeepAlive;
let useRoute: typeof UseRoute;
let dom: Window;

beforeAll(async () => {
	dom = new Window({ url: "https://app.test/" });
	Object.assign(globalThis, {
		document: dom.document,
		HTMLElement: dom.HTMLElement,
		Node: dom.Node,
		navigator: dom.navigator,
		MutationObserver: dom.MutationObserver,
		requestAnimationFrame: dom.requestAnimationFrame.bind(dom),
		cancelAnimationFrame: dom.cancelAnimationFrame.bind(dom),
		window: dom,
		IS_REACT_ACT_ENVIRONMENT: true,
	});
	const react = await import("react");
	mock.module("./use-page-content", () => ({
		...actualContent,
		UsePageContent: (props: ContentProps) => {
			if (crash) throw new Error("page crashed");
			rendered.push(props);
			react.useEffect(() => {
				mounts += 1;
			}, []);
			return react.createElement("div", {
				"data-content": props.routePath ?? "",
				"data-flowpilot-page-event-id": "event",
			});
		},
	}));
	keepAlive = await import("./use-keep-alive");
	useRoute = await import("./use-route-page");
});

afterAll(() => {
	mock.module("./use-page-content", () => actualContent);
});

const native = {
	push: mock((_href: string) => {}),
	replace: mock((_href: string) => {}),
	back: mock(() => {}),
	forward: mock(() => {}),
	refresh: mock(() => {}),
	prefetch: mock(() => {}),
	experimental_gesturePush: mock(() => {}),
	bfcacheId: "use-route",
};

const at = (href: string): RouteLocation => {
	const url = new URL(href, "https://app.test");
	return { pathname: url.pathname, searchParams: url.searchParams };
};

class RouteBoundary extends Component<
	{ children: ReactNode },
	{ error: unknown; attempt: number }
> {
	state = { error: null as unknown, attempt: 0 };
	static getDerivedStateFromError(error: unknown) {
		return { error };
	}
	render() {
		if (this.state.error)
			return (
				<button
					type="button"
					data-route-error={String(this.state.error)}
					onClick={() =>
						this.setState(({ attempt }) => ({
							error: null,
							attempt: attempt + 1,
						}))
					}
				/>
			);
		return this.props.children;
	}
}

describe("the /use route", () => {
	let root: Root | null = null;
	let host: HTMLElement | null = null;
	const eventConfig = {} as ContentProps["eventConfig"];
	const notFound = <div data-not-found="" />;

	afterEach(async () => {
		await act(async () => root?.unmount());
		root = null;
		host?.remove();
		host = null;
		rendered.length = 0;
		mounts = 0;
		crash = false;
		native.replace.mockClear();
	});

	async function show(href: string, hosted: boolean) {
		// The browser shows the address the router committed.
		dom.happyDOM.setURL(new URL(href, "https://app.test").href);
		if (!root) {
			host = dom.document.createElement("div") as unknown as HTMLElement;
			dom.document.body.appendChild(host as never);
			root = createRoot(host, { onCaughtError: () => {} });
		}
		const location = at(href);
		const routed = location.pathname.startsWith("/use") ? (
			<RouteBoundary>
				<useRoute.UseRoutePage eventConfig={eventConfig} notFound={notFound} />
			</RouteBoundary>
		) : (
			<div data-route={location.pathname} />
		);
		await act(async () =>
			root?.render(
				<AuthContext.Provider
					value={{ user: { profile: { sub: "user" } } } as never}
				>
					<AppRouterContext.Provider value={native as never}>
						<PathnameContext.Provider value={location.pathname}>
							<SearchParamsContext.Provider value={location.searchParams}>
								{hosted ? (
									<keepAlive.UseKeepAliveHost>
										{routed}
									</keepAlive.UseKeepAliveHost>
								) : (
									routed
								)}
							</SearchParamsContext.Provider>
						</PathnameContext.Provider>
					</AppRouterContext.Provider>
				</AuthContext.Provider>,
			),
		);
	}

	test("renders the app itself where nothing hosts it", async () => {
		await show("/use/orders?id=a", false);
		expect(rendered.at(-1)?.routePath).toBe("/orders");
		expect(rendered.at(-1)?.active).toBe(true);
		expect(host?.querySelector("[data-use-keep-alive]")).toBeNull();
		await show("/library", false);
		expect(host?.querySelector("[data-content]")).toBeNull();
	});

	test("hands the app to the host, which keeps its route while it is parked", async () => {
		await show("/use/orders?id=a", true);
		expect(mounts).toBe(1);
		expect(
			host
				?.querySelector('[data-use-keep-alive="active"] [data-content]')
				?.getAttribute("data-content"),
		).toBe("/orders");

		await show("/library", true);
		expect(mounts).toBe(1);
		expect(rendered.at(-1)?.active).toBe(false);
		expect(rendered.at(-1)?.routePath).toBe("/orders");
		expect(native.replace).not.toHaveBeenCalled();

		await show("/use/orders?id=a", true);
		expect(mounts).toBe(1);
		expect(rendered.at(-1)?.active).toBe(true);
		expect(rendered.at(-1)?.routePath).toBe("/orders");
	});

	test("an address without an app shows the not-found screen", async () => {
		await show("/use", true);
		expect(host?.querySelector("[data-not-found]")).not.toBeNull();
		expect(host?.querySelector("[data-use-keep-alive]")).toBeNull();
	});

	test("a crash shows in the route and a retry opens the page again", async () => {
		const error = console.error;
		console.error = () => {};
		try {
			crash = true;
			await show("/use?id=a", true);
			const failed = host?.querySelector("[data-route-error]");
			expect(failed?.getAttribute("data-route-error")).toContain(
				"page crashed",
			);
			expect(host?.querySelector("[data-use-keep-alive]")).toBeNull();

			crash = false;
			await act(async () => (failed as HTMLElement).click());
		} finally {
			console.error = error;
		}
		expect(host?.querySelector("[data-route-error]")).toBeNull();
		expect(host?.querySelector("[data-content]")).not.toBeNull();
	});
});
