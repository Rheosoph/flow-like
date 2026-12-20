"use client";

import { useTranslation } from "@flow-like/locales";
import { Search, SquarePen } from "lucide-react";
import { type ReactNode, useCallback, useRef, useState } from "react";
import { newChatRoute } from "../../../state/global-chat/bot-chats";
import { useSpotlightStore } from "../../../state/spotlight-state";
import { useLongPress } from "../../interfaces/chat-default/message-touch-menu";
import {
	SidebarContent,
	SidebarFooter,
	SidebarHeader,
	SidebarMenu,
	SidebarMenuItem,
	useSidebar,
} from "../../ui/sidebar";
import { BuildNav } from "../builder-tools";
import { ShellChatList } from "../chat-list";
import {
	NewConversationDialog,
	type NewConversationKind,
} from "../new-conversation-dialog";
import { useNewConversationItems, useOpenChatBot } from "../shell-header";
import { ShellLink } from "../shell-link";
import { PhoneMenuSheet } from "./chat-action-sheet";

/** Looks like a search field; opens the ⌘K palette, which searches chats, apps and pages. */
function DrawerSearch() {
	const { t } = useTranslation("nav");
	const { setOpenMobile } = useSidebar();
	const openSpotlight = useSpotlightStore((state) => state.open);
	return (
		<button
			type="button"
			onClick={() => {
				setOpenMobile(false);
				openSpotlight();
			}}
			className="flex h-11 min-w-0 flex-1 items-center gap-2.5 rounded-full bg-sidebar-accent/70 px-3.5 text-left text-[15px] text-sidebar-foreground/60 outline-none transition-colors hover:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-sidebar-ring"
		>
			<Search aria-hidden className="size-4 shrink-0" />
			<span className="truncate">
				{t("shell.search", "Search chats and apps")}
			</span>
		</button>
	);
}

/**
 * New chat as a round button beside search. Holding it, or its button for keyboards and screen
 * readers, opens the other ways to start a conversation.
 */
function DrawerNewChat() {
	const { t } = useTranslation("nav");
	const botId = useOpenChatBot();
	const [dialog, setDialog] = useState<NewConversationKind | null>(null);
	const [sheetOpen, setSheetOpen] = useState(false);
	const items = useNewConversationItems(setDialog);
	const holdRef = useRef<HTMLSpanElement | null>(null);
	const openSheet = useCallback(() => setSheetOpen(true), []);
	useLongPress(holdRef, items !== null, openSheet);
	const moreLabel = t("shell.newChatMenu", "More ways to start a chat");
	return (
		<>
			<span ref={holdRef} className="contents">
				<ShellLink
					href={newChatRoute(botId)}
					aria-label={t("shell.newChat", "New chat")}
					className="inline-flex size-11 shrink-0 select-none items-center justify-center rounded-full border border-sidebar-border bg-sidebar text-sidebar-foreground outline-none transition-colors [-webkit-touch-callout:none] hover:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-sidebar-ring"
				>
					<SquarePen aria-hidden className="size-4.75" />
				</ShellLink>
			</span>
			{items && (
				<>
					<button
						type="button"
						onClick={openSheet}
						className="sr-only rounded-full px-3 text-[13px] focus-visible:not-sr-only focus-visible:ring-2 focus-visible:ring-sidebar-ring"
					>
						{moreLabel}
					</button>
					<PhoneMenuSheet
						open={sheetOpen}
						onOpenChange={setSheetOpen}
						title={moreLabel}
						items={items}
					/>
				</>
			)}
			{dialog && (
				<NewConversationDialog kind={dialog} onClose={() => setDialog(null)} />
			)}
		</>
	);
}

export interface PhoneDrawerProps {
	switcher: ReactNode;
	pinned: ReactNode;
	account: ReactNode;
	signedIn: boolean;
	onCreateProject?: (projectName: string, isOnline: boolean) => Promise<void>;
}

/**
 * The phone's menu, opened from ☰: search and New chat, then what is pinned, Build while Builder
 * tools are on, and every chat by day. Apps live in Home's Apps tab. The account sits at the
 * bottom and opens the account sheet.
 */
export function PhoneDrawer({
	switcher,
	pinned,
	account,
	signedIn,
	onCreateProject,
}: Readonly<PhoneDrawerProps>) {
	return (
		<>
			<SidebarHeader className="gap-2 px-2.5 pt-2.5 pb-1">
				<SidebarMenu>
					<SidebarMenuItem>{switcher}</SidebarMenuItem>
				</SidebarMenu>
				<div className="flex items-center gap-2">
					<DrawerSearch />
					<DrawerNewChat />
				</div>
			</SidebarHeader>
			<SidebarContent className="gap-0">
				{pinned}
				<BuildNav onCreateProject={onCreateProject} signedIn={signedIn} />
				<ShellChatList phone />
			</SidebarContent>
			<SidebarFooter className="border-t border-sidebar-border px-2 py-1.5">
				<SidebarMenu>
					<SidebarMenuItem>{account}</SidebarMenuItem>
				</SidebarMenu>
			</SidebarFooter>
		</>
	);
}
