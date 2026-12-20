import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PhoneTabs } from "./phone-tabs";

const shell = vi.hoisted(() => ({
	isMobile: true,
	pathname: "/",
	tab: "chat" as "chat" | "dashboard" | "apps" | null,
	push: vi.fn(),
	setMode: vi.fn(),
}));

vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({
		t: (_key: string, fallback: string) =>
			typeof fallback === "string" ? fallback : _key,
	}),
}));
vi.mock("next/navigation", () => ({ usePathname: () => shell.pathname }));
vi.mock("../../ui/sidebar", () => ({
	useSidebar: () => ({ isMobile: shell.isMobile }),
}));
vi.mock("../../../lib/client-navigation", () => ({
	useClientRouter: () => ({ push: shell.push }),
}));
vi.mock("../../home/chat-start/use-home-mode", () => ({
	useHomeMode: () => ({ tab: shell.tab, setMode: shell.setMode }),
}));
vi.mock("../../home/chat-start/use-launchpad-feeds", () => ({
	useNewExploreApps: () => ({ apps: [], loading: false }),
}));

let root: Root;
let container: HTMLDivElement;

async function render() {
	await act(async () => root.render(<PhoneTabs />));
}

const tab = (label: string) =>
	container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
const current = () =>
	container.querySelector('[aria-current="page"]')?.getAttribute("aria-label");

beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	shell.isMobile = true;
	shell.pathname = "/";
	shell.tab = "chat";
	shell.push.mockReset();
	shell.setMode.mockReset();
	localStorage.clear();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

describe("the phone's bottom tabs", () => {
	it("light Home's mode and switch it in place", async () => {
		await render();
		expect(current()).toBe("Chat");
		await act(async () => tab("Dashboard")?.click());
		expect(shell.setMode).toHaveBeenCalledWith("dashboard");
		expect(shell.push).not.toHaveBeenCalled();
	});

	it("open Apps as its own link", async () => {
		await render();
		await act(async () => tab("Apps")?.click());
		expect(shell.push).toHaveBeenCalledWith("/?mode=apps");
		expect(shell.setMode).not.toHaveBeenCalled();
	});

	it("stay on My Apps with Apps lit, and lead back to Home", async () => {
		shell.pathname = "/library";
		await render();
		expect(current()).toBe("Apps");
		await act(async () => tab("Chat")?.click());
		expect(shell.setMode).toHaveBeenCalledWith("chat");
		expect(shell.push).toHaveBeenCalledWith("/");
	});

	it("leave chats and deeper pages the whole screen", async () => {
		shell.pathname = "/chat";
		await render();
		expect(container.querySelector("[data-fl-phone-tabs]")).toBeNull();
	});

	it("draw nothing on a wide screen", async () => {
		shell.isMobile = false;
		await render();
		expect(container.querySelector("[data-fl-phone-tabs]")).toBeNull();
	});
});
