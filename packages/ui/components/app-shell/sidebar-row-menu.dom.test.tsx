import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { act } from "react";
import {
	installDomGlobals,
	restoreDomGlobals,
	settle,
	domWindow as window,
} from "../bots-tab/testing/dom-harness";

installDomGlobals();
const previousDomRect = Object.getOwnPropertyDescriptor(globalThis, "DOMRect");
Object.assign(globalThis, { DOMRect: window.DOMRect });

const { createRoot } = await import("react-dom/client");
const { SidebarMenu, SidebarMenuButton, SidebarMenuItem, SidebarProvider } =
	await import("../ui/sidebar");
const { SidebarRowMenu } = await import("./sidebar-row-menu");

let root: ReturnType<typeof createRoot>;
const selected: string[] = [];

function row() {
	return (
		<SidebarProvider defaultOpen={false}>
			<SidebarMenu>
				<SidebarMenuItem>
					<SidebarRowMenu
						items={(kit) => (
							<kit.Item onSelect={() => selected.push("unpin")}>
								Unpin Scout
							</kit.Item>
						)}
					>
						<SidebarMenuButton asChild tooltip="Scout">
							<a href="/chat?bot=scout" data-row="">
								Scout
							</a>
						</SidebarMenuButton>
					</SidebarRowMenu>
				</SidebarMenuItem>
			</SidebarMenu>
		</SidebarProvider>
	);
}

function menuItem(text: string): HTMLElement | undefined {
	return [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
		(item) => item.textContent?.includes(text),
	);
}

describe("SidebarRowMenu", () => {
	beforeAll(async () => {
		const container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		await act(async () => root.render(row()));
		await settle();
	});

	afterAll(async () => {
		await act(async () => root.unmount());
		restoreDomGlobals();
		if (previousDomRect)
			Object.defineProperty(globalThis, "DOMRect", previousDomRect);
		else Reflect.deleteProperty(globalThis, "DOMRect");
	});

	test("right-click on a collapsed rail row opens its menu and runs the item", async () => {
		const link = document.querySelector<HTMLElement>("[data-row]");
		expect(link).not.toBeNull();
		expect(menuItem("Unpin Scout")).toBeUndefined();
		await act(async () => {
			link?.dispatchEvent(
				new window.MouseEvent("contextmenu", {
					bubbles: true,
					cancelable: true,
				}) as unknown as Event,
			);
		});
		await settle();
		const item = menuItem("Unpin Scout");
		expect(item).toBeDefined();
		await act(async () => item?.click());
		await settle();
		expect(selected).toEqual(["unpin"]);
	});
});
