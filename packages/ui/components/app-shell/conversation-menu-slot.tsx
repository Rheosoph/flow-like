"use client";

import {
	type ReactNode,
	createContext,
	useContext,
	useLayoutEffect,
	useMemo,
	useState,
	useSyncExternalStore,
} from "react";
import type { IConversation } from "../../state/backend-state/inbox-state";
import {
	type ConversationListContext,
	useListConversationMenu,
} from "../bots-tab/conversation-timeline";
import type { MenuItems, MenuKit } from "../bots-tab/row-menu";

interface Published {
	id: string;
	items: MenuItems;
}

interface MenuStore {
	read: (conversationId: string) => MenuItems | null;
	subscribe: (listener: () => void) => () => void;
	publish: (next: Published | null) => void;
}

function createMenuStore(): MenuStore {
	let current: Published | null = null;
	const listeners = new Set<() => void>();
	return {
		read: (conversationId) =>
			current?.id === conversationId ? current.items : null,
		subscribe: (listener) => {
			listeners.add(listener);
			return () => {
				listeners.delete(listener);
			};
		},
		publish: (next) => {
			current = next;
			for (const listener of listeners) listener();
		},
	};
}

interface MenuSlot {
	store: MenuStore;
	/** Points the list's one menu at a conversation, before its row's menu shows. */
	aim: (conversation: IConversation) => void;
}

const MenuSlotContext = createContext<MenuSlot | null>(null);

function useMenuSlot(): MenuSlot {
	const slot = useContext(MenuSlotContext);
	if (!slot)
		throw new Error(
			"A conversation row's menu must sit inside ConversationMenuScope",
		);
	return slot;
}

/** The items of the conversation the list's menu points at; nothing while it points elsewhere. */
export function ConversationMenuItems({
	conversationId,
	kit,
}: Readonly<{ conversationId: string; kit: MenuKit }>) {
	const { store } = useMenuSlot();
	const read = () => store.read(conversationId);
	const items = useSyncExternalStore(store.subscribe, read, read);
	return items ? items(kit) : null;
}

/** A row's menu items and the handler its menus call on opening, which points the list's menu at it. */
export function useConversationRowMenu(conversation: IConversation): {
	items: MenuItems;
	onOpenChange: (open: boolean) => void;
	aim: () => void;
} {
	const { aim } = useMenuSlot();
	return useMemo(
		() => ({
			items: (kit: MenuKit) => (
				<ConversationMenuItems conversationId={conversation.id} kit={kit} />
			),
			onOpenChange: (open: boolean) => {
				if (open) aim(conversation);
			},
			aim: () => aim(conversation),
		}),
		[aim, conversation],
	);
}

function MenuHost({
	conversation,
	context,
	store,
}: Readonly<{
	conversation: IConversation;
	context: ConversationListContext;
	store: MenuStore;
}>) {
	const { items, dialogs } = useListConversationMenu(conversation, context);
	useLayoutEffect(() => {
		store.publish({ id: conversation.id, items });
	});
	useLayoutEffect(() => () => store.publish(null), [store]);
	return <>{dialogs}</>;
}

/**
 * One conversation menu for a whole list, so its dialogs mount once instead of once per row. It
 * follows the row whose menu opened last and stays there while that row's dialogs are open; a
 * conversation that leaves the list keeps its menu until another row's opens.
 */
export function ConversationMenuScope({
	conversations,
	context,
	children,
}: Readonly<{
	conversations: readonly IConversation[];
	context: ConversationListContext;
	children: ReactNode;
}>) {
	const store = useMemo(createMenuStore, []);
	const [aimed, setAimed] = useState<IConversation | null>(null);
	const slot = useMemo<MenuSlot>(() => ({ store, aim: setAimed }), [store]);
	const target = useMemo(
		() =>
			aimed
				? (conversations.find((item) => item.id === aimed.id) ?? aimed)
				: null,
		[aimed, conversations],
	);
	return (
		<MenuSlotContext.Provider value={slot}>
			{children}
			{target && (
				<MenuHost
					key={target.id}
					conversation={target}
					context={context}
					store={store}
				/>
			)}
		</MenuSlotContext.Provider>
	);
}
