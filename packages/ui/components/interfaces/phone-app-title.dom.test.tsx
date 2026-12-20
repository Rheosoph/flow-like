import type { AnchorHTMLAttributes } from "react";
import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { IRouteMapping } from "../../state/backend-state/route-state";
import {
	MobileHeaderProvider,
	useMobileHeaderControls,
} from "../ui/mobile-header";
import { PhoneAppHeader, PhoneAppTitle } from "./phone-app-title";

const apps = vi.hoisted(() => ({
	list: [] as [unknown, unknown][],
}));

vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({
		t: (_key: string, fallback: string, values?: Record<string, string>) =>
			fallback.replace(/\{\{(\w+)\}\}/g, (_, name) => values?.[name] ?? ""),
	}),
}));
vi.mock("../ui/sidebar", () => ({ SidebarTrigger: () => null }));
vi.mock("../../state/backend-state", () => ({
	useBackend: () => ({ appState: { getApps: () => {} } }),
}));
vi.mock("../../hooks/use-invoke", () => ({
	useInvoke: () => ({ data: apps.list }),
}));
vi.mock("../app-shell/shell-link", () => ({
	ShellLink: (props: AnchorHTMLAttributes<HTMLAnchorElement>) => (
		<a {...props} />
	),
}));
vi.mock("../ui/app-type-mark", () => ({ AppTypeMark: () => null }));

const route = (path: string) => ({ path }) as unknown as IRouteMapping;
const ROUTES = [route("/"), route("/inbox"), route("/triage")];

let root: Root;
let container: HTMLDivElement;

async function show(node: React.ReactNode) {
	await act(async () => root.render(node));
	await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
}

const trigger = () =>
	container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]');
const sheetRows = () =>
	[
		...document.querySelectorAll<HTMLElement>(
			'[role="dialog"] > div button, [role="dialog"] > div a',
		),
	].map((row) => row.textContent);

beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	apps.list = [
		[
			{ id: "helpdesk", app_type: "Page" },
			{ name: "Helpdesk", description: "IT help for the office" },
		],
	];
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

describe("PhoneAppTitle", () => {
	it("names the app and opens its pages, About and All my apps", async () => {
		const navigate = vi.fn();
		await show(
			<PhoneAppTitle
				appId="helpdesk"
				routes={ROUTES}
				currentRoutePath="/inbox/"
				onNavigateRoute={navigate}
			/>,
		);
		expect(trigger()?.textContent).toBe("Helpdesk");
		expect(trigger()?.getAttribute("aria-label")).toBe(
			"Helpdesk: pages and details",
		);

		await act(async () => trigger()?.click());
		expect(sheetRows()).toEqual([
			"Home",
			"inbox",
			"triage",
			"About this app",
			"All my apps",
		]);
		expect(
			document.querySelector('[role="dialog"] [aria-current="page"]')
				?.textContent,
		).toBe("inbox");
		expect(
			document
				.querySelector('[role="dialog"] a[href^="/store"]')
				?.getAttribute("href"),
		).toBe("/store?id=helpdesk");

		const triage = [
			...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'),
		].find((row) => row.textContent === "triage");
		await act(async () => triage?.click());
		expect(navigate).toHaveBeenCalledWith("/triage");
		await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
		expect(document.querySelector('[role="dialog"]')).toBeNull();
	});

	it("lists no pages for an app with one", async () => {
		await show(
			<PhoneAppTitle
				appId="helpdesk"
				routes={[route("/")]}
				onNavigateRoute={() => {}}
			/>,
		);
		await act(async () => trigger()?.click());
		expect(sheetRows()).toEqual(["About this app", "All my apps"]);
	});

	it("stays empty for an app it does not know", async () => {
		await show(<PhoneAppTitle appId="elsewhere" />);
		expect(container.innerHTML).toBe("");
	});
});

describe("PhoneAppHeader", () => {
	function Bar() {
		const controls = useMobileHeaderControls();
		return <div data-bar>{controls?.title}</div>;
	}

	it("puts the app in the bar only while its page is on screen", async () => {
		const render = (active: boolean) =>
			show(
				<MobileHeaderProvider>
					<Bar />
					<PhoneAppHeader active={active} appId="helpdesk" routes={ROUTES} />
				</MobileHeaderProvider>,
			);
		await render(true);
		expect(container.querySelector("[data-bar]")?.textContent).toBe("Helpdesk");
		await render(false);
		expect(container.querySelector("[data-bar]")?.textContent).toBe("");
	});
});
