import { afterAll, beforeAll, describe, expect, mock, test } from "bun:test";
import { act, useState } from "react";
import type { IConversation } from "../../state/backend-state/inbox-state";
import type { MenuKit } from "../bots-tab/row-menu";
import {
	installDomGlobals,
	restoreDomGlobals,
	settle,
	domWindow as window,
} from "../bots-tab/testing/dom-harness";

installDomGlobals();
const previousDomRect = Object.getOwnPropertyDescriptor(globalThis, "DOMRect");
Object.assign(globalThis, { DOMRect: window.DOMRect });

afterAll(() => {
	restoreDomGlobals();
	if (previousDomRect)
		Object.defineProperty(globalThis, "DOMRect", previousDomRect);
	else Reflect.deleteProperty(globalThis, "DOMRect");
});

const hosted: string[] = [];

mock.module("../bots-tab/conversation-timeline", () => ({
	useListConversationMenu: (conversation: IConversation) => {
		const [editing, setEditing] = useState(false);
		hosted.push(conversation.id);
		return {
			items: (kit: MenuKit) => (
				<kit.Item onSelect={() => setEditing(true)}>
					Edit {conversation.id}
				</kit.Item>
			),
			dialogs: editing ? (
				<div data-dialog={conversation.id}>Editing {conversation.id}</div>
			) : null,
		};
	},
}));

const { createRoot } = await import("react-dom/client");
const { SidebarMenu, SidebarMenuButton, SidebarMenuItem, SidebarProvider } =
	await import("../ui/sidebar");
const { SidebarRowMenu } = await import("./sidebar-row-menu");
const { ConversationMenuScope, useConversationRowMenu } = await import(
	"./conversation-menu-slot"
);
const { ChatActionSheet } = await import("./mobile/chat-action-sheet");

function conversation(id: string): IConversation {
	return { id, kind: "group", members: [] } as unknown as IConversation;
}

const alpha = conversation("alpha");
const beta = conversation("beta");

function Row({ item }: Readonly<{ item: IConversation }>) {
	const menu = useConversationRowMenu(item);
	return (
		<SidebarMenuItem>
			<SidebarRowMenu items={menu.items} onOpenChange={menu.onOpenChange}>
				<SidebarMenuButton asChild>
					<a href={`/chat?conversation=${item.id}`} data-row={item.id}>
						{item.id}
					</a>
				</SidebarMenuButton>
			</SidebarRowMenu>
		</SidebarMenuItem>
	);
}

function List({ items }: Readonly<{ items: IConversation[] }>) {
	return (
		<SidebarProvider>
			<ConversationMenuScope conversations={items} context={{} as never}>
				<SidebarMenu>
					{items.map((item) => (
						<Row key={item.id} item={item} />
					))}
				</SidebarMenu>
			</ConversationMenuScope>
		</SidebarProvider>
	);
}

let root: ReturnType<typeof createRoot>;

function menuItem(text: string): HTMLElement | undefined {
	return [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
		(item) => item.textContent?.includes(text),
	);
}

async function rightClick(id: string) {
	const row = document.querySelector<HTMLElement>(`[data-row="${id}"]`);
	await act(async () => {
		row?.dispatchEvent(
			new window.MouseEvent("contextmenu", {
				bubbles: true,
				cancelable: true,
			}) as unknown as Event,
		);
	});
	await settle();
}

describe("ConversationMenuScope", () => {
	beforeAll(async () => {
		const container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		await act(async () => root.render(<List items={[alpha, beta]} />));
		await settle();
	});

	afterAll(async () => {
		await act(async () => root.unmount());
	});

	test("no row's menu is hosted before one opens", () => {
		expect(hosted).toEqual([]);
	});

	test("a row's menu shows that row's items from the list's one host", async () => {
		await rightClick("beta");
		expect(menuItem("Edit beta")).toBeDefined();
		expect(menuItem("Edit alpha")).toBeUndefined();
		expect(new Set(hosted)).toEqual(new Set(["beta"]));
	});

	test("an item's dialog stays open after the menu closes", async () => {
		await act(async () => menuItem("Edit beta")?.click());
		await settle();
		expect(menuItem("Edit beta")).toBeUndefined();
		expect(document.querySelector('[data-dialog="beta"]')).not.toBeNull();
	});

	test("the dialog outlives its conversation leaving the list", async () => {
		await act(async () => root.render(<List items={[alpha]} />));
		await settle();
		expect(document.querySelector('[data-dialog="beta"]')).not.toBeNull();
	});

	test("another row's menu moves the host to that row", async () => {
		await rightClick("alpha");
		expect(menuItem("Edit alpha")).toBeDefined();
		expect(document.querySelector('[data-dialog="beta"]')).toBeNull();
	});
});

const gamma = conversation("gamma");
const noop = () => undefined;

function PhoneList() {
	const [open, setOpen] = useState(false);
	return (
		<SidebarProvider>
			<ConversationMenuScope conversations={[gamma]} context={{} as never}>
				<PhoneRow onOpen={() => setOpen(true)} />
				<ChatActionSheet
					target={{
						type: "conversation",
						chat: {
							id: "gamma",
							kind: "group",
							title: "Gamma",
							face: { type: "room", roomId: "gamma", imageUrl: null },
							lastActivityAt: "",
							unreadCount: 0,
							pinnedAt: null,
							need: null,
							botChat: null,
							conversation: gamma,
						},
					}}
					open={open}
					onOpenChange={setOpen}
					botPinned={false}
					onTogglePinBot={noop}
					onTogglePinChat={noop}
					onRename={noop}
					onDelete={noop}
				/>
			</ConversationMenuScope>
		</SidebarProvider>
	);
}

function PhoneRow({ onOpen }: Readonly<{ onOpen: () => void }>) {
	const menu = useConversationRowMenu(gamma);
	return (
		<button
			type="button"
			data-phone-more=""
			onClick={() => {
				menu.aim();
				onOpen();
			}}
		>
			More
		</button>
	);
}

function sheetRow(text: string): HTMLButtonElement | undefined {
	return [
		...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'),
	].find((button) => button.textContent?.includes(text));
}

describe("ChatActionSheet for a conversation", () => {
	let phoneRoot: ReturnType<typeof createRoot>;

	beforeAll(async () => {
		const container = document.createElement("div");
		document.body.append(container);
		phoneRoot = createRoot(container);
		await act(async () => phoneRoot.render(<PhoneList />));
		await settle();
	});

	afterAll(async () => {
		await act(async () => phoneRoot.unmount());
	});

	test("lists the conversation's options and closes before one runs", async () => {
		await act(async () =>
			document.querySelector<HTMLElement>("[data-phone-more]")?.click(),
		);
		await settle();
		const edit = sheetRow("Edit gamma");
		expect(edit).toBeDefined();
		await act(async () => edit?.click());
		await settle(400);
		expect(sheetRow("Edit gamma")).toBeUndefined();
		expect(document.querySelector('[data-dialog="gamma"]')).not.toBeNull();
	});
});
