import type { AnchorHTMLAttributes } from "react";
import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MobileHeaderProvider, useMobileHeader } from "../../ui/mobile-header";
import { PhoneHeader } from "./phone-header";

const shell = vi.hoisted(() => ({
	isMobile: true,
	pathname: "/chat",
	activity: false,
	toggleSidebar: () => {},
}));

vi.mock("@flow-like/flow-like-ui", () => ({ SidebarTrigger: () => null }));
vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({ t: (_key: string, fallback: string) => fallback }),
}));
vi.mock("next/navigation", () => ({ usePathname: () => shell.pathname }));
vi.mock("../../ui/sidebar", () => ({
	useSidebar: () => ({
		isMobile: shell.isMobile,
		openMobile: false,
		toggleSidebar: shell.toggleSidebar,
	}),
}));
vi.mock("../shell-header", () => ({ useOpenChatBot: () => "b-scout" }));
vi.mock("../../execution-indicator", () => ({
	RunningTasksIndicator: ({ placement }: { placement?: string }) =>
		shell.activity && placement === "header" ? (
			<button type="button" aria-label="Activity" />
		) : null,
}));
vi.mock("../shell-link", () => ({
	ShellLink: (props: AnchorHTMLAttributes<HTMLAnchorElement>) => (
		<a {...props} />
	),
}));

const page = { right: true };

function Page() {
	useMobileHeader(
		{
			title: <span data-title>Scout · Auto</span>,
			right: page.right
				? [
						<button key="call" type="button">
							Call
						</button>,
						<button key="more" type="button">
							More
						</button>,
					]
				: undefined,
		},
		[],
	);
	return null;
}

let root: Root;
let container: HTMLDivElement;

async function render() {
	await act(async () => {
		root.render(
			<MobileHeaderProvider>
				<PhoneHeader />
				<Page />
			</MobileHeaderProvider>,
		);
	});
}

const labels = () =>
	[...container.querySelectorAll("header button, header a")].map(
		(element) => element.getAttribute("aria-label") ?? element.textContent,
	);

beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	shell.isMobile = true;
	shell.pathname = "/chat";
	shell.activity = false;
	page.right = true;
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

describe("the phone header", () => {
	it("puts the page's title and buttons between the menu and New chat", async () => {
		await render();
		expect(labels()).toEqual(["Open menu", "Call", "More", "New chat"]);
		expect(container.querySelector("[data-title]")?.textContent).toBe(
			"Scout · Auto",
		);
		expect(
			container.querySelector('a[aria-label="New chat"]')?.getAttribute("href"),
		).toBe("/?mode=chat&bot=b-scout");
		expect(
			document.documentElement.style.getPropertyValue("--mobile-header-height"),
		).not.toBe("");
	});

	it("groups the page's buttons and New chat in one capsule", async () => {
		await render();
		const capsule = container.querySelector("[data-fl-header-actions]");
		expect(
			[...(capsule?.querySelectorAll("button, a") ?? [])].map(
				(element) => element.getAttribute("aria-label") ?? element.textContent,
			),
		).toEqual(["Call", "More", "New chat"]);
	});

	it("shows run activity in the capsule, before New chat, while there is any", async () => {
		shell.activity = true;
		await render();
		expect(labels()).toEqual([
			"Open menu",
			"Call",
			"More",
			"Activity",
			"New chat",
		]);
	});

	it("leaves New chat out on the pages with bottom tabs", async () => {
		for (const pathname of ["/", "/library"]) {
			shell.pathname = pathname;
			await render();
			expect(labels()).toEqual(["Open menu", "Call", "More"]);
		}
	});

	it("keeps the title centred with a spacer when nothing sits on the right", async () => {
		shell.pathname = "/";
		page.right = false;
		await render();
		expect(labels()).toEqual(["Open menu"]);
		expect(
			container.querySelector("[data-fl-header-actions]")?.childElementCount,
		).toBe(0);
		expect(
			container.querySelector("header > span[aria-hidden]"),
		).not.toBeNull();
	});

	it("leaves New chat out where the page owns the window", async () => {
		shell.pathname = "/flow";
		await render();
		expect(labels()).toEqual(["Open menu", "Call", "More"]);
	});

	it("gives way to the handle of a page that fills the screen", async () => {
		function FullScreenPage() {
			useMobileHeader({ handle: <button type="button">Helpdesk</button> }, []);
			return null;
		}
		await act(async () => {
			root.render(
				<MobileHeaderProvider>
					<PhoneHeader />
					<FullScreenPage />
				</MobileHeaderProvider>,
			);
		});
		expect(container.querySelector("header")).toBeNull();
		expect(container.querySelector("button")?.textContent).toBe("Helpdesk");
		expect(
			document.documentElement.style.getPropertyValue("--mobile-header-height"),
		).toBe("0px");
	});

	it("draws nothing on a wide screen, where the sidebar stays", async () => {
		shell.isMobile = false;
		await render();
		expect(container.querySelector("header")).toBeNull();
	});
});
