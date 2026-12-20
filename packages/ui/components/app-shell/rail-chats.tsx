"use client";

import { useTranslation } from "@flow-like/locales";
import { MessagesSquare, Pin } from "lucide-react";
import { usePathname, useSearchParams } from "next/navigation";
import { useMemo } from "react";
import { cn } from "../../lib/utils";
import { CHAT_ROUTE, botChatRoute } from "../../state/global-chat/bot-chats";
import type { CrewDirectory } from "../bots-tab/use-crew-directory";
import { BotsNavBadge } from "../global-chat/bots-nav-badge";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuGroup,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import {
	SidebarMenu,
	SidebarMenuButton,
	SidebarMenuItem,
	useSidebar,
} from "../ui/sidebar";
import { ShellChatFace } from "./chat-face";
import {
	NeedTag,
	WaitingContent,
	useNeedLabel,
	useWaitingDialog,
	useWaitingView,
} from "./chat-needs";
import {
	type IShellChat,
	groupShellChats,
	openShellChatId,
} from "./shell-chats-model";
import { ShellLink } from "./shell-link";
import { type ShellWaiting, useShellChats } from "./use-shell-chats";

const RAIL_CHAT_LIMIT = 12;
/** Menu items shrink every svg without a size class; bot faces keep their own size. */
const ITEM =
	"min-h-9 gap-2.5 rounded-md px-2 [&_.fl-bot-svg]:size-(--bot-size)!";

function RailChatItem({
	chat,
	active,
}: Readonly<{ chat: IShellChat; active: boolean }>) {
	const { t } = useTranslation("nav");
	const needLabel = useNeedLabel();
	const unread = chat.unreadCount > 0 && !active && !chat.need;
	return (
		<DropdownMenuItem asChild className={cn(ITEM, active && "bg-accent")}>
			<ShellLink
				href={botChatRoute(chat.id)}
				aria-current={active ? "page" : undefined}
			>
				<ShellChatFace face={chat.face} title={chat.title} />
				<span
					className={cn("min-w-0 flex-1 truncate", unread && "font-semibold")}
				>
					{chat.title}
				</span>
				{chat.need ? (
					<NeedTag>{needLabel(chat.need)}</NeedTag>
				) : (
					chat.pinnedAt && (
						<Pin
							aria-hidden
							className="size-3! shrink-0 fill-current text-muted-foreground"
						/>
					)
				)}
				{unread && (
					<span className="size-2 shrink-0 rounded-full bg-primary">
						<span className="sr-only">{t("shell.unread", "Unread")}</span>
					</span>
				)}
			</ShellLink>
		</DropdownMenuItem>
	);
}

function RailWaitingItem({
	item,
	directory,
}: Readonly<{ item: ShellWaiting; directory: CrewDirectory }>) {
	const view = useWaitingView(item, directory);
	const show = useWaitingDialog((state) => state.show);
	if (view.href)
		return (
			<DropdownMenuItem asChild className={ITEM}>
				<ShellLink href={view.href}>
					<WaitingContent view={view} />
				</ShellLink>
			</DropdownMenuItem>
		);
	return (
		<DropdownMenuItem className={ITEM} onSelect={() => show(item.key)}>
			<WaitingContent view={view} />
		</DropdownMenuItem>
	);
}

/** The flyout's rows, read only while it is open: what waits first, then pinned and latest chats. */
function RailChatItems({
	conversation,
	bot,
}: Readonly<{ conversation: string | null; bot: string | null }>) {
	const { t } = useTranslation("nav");
	const shell = useShellChats();
	const activeId = openShellChatId(shell.chats, { conversation, bot });
	const waiting = shell.waiting.slice(0, RAIL_CHAT_LIMIT);
	const recent = useMemo(
		() =>
			groupShellChats(shell.chats)
				.flatMap((group) => group.chats)
				.slice(0, Math.max(0, RAIL_CHAT_LIMIT - waiting.length)),
		[shell.chats, waiting.length],
	);
	if (recent.length === 0 && waiting.length === 0)
		return shell.isLoading ? null : (
			<p className="px-2 pb-1.5 text-xs leading-relaxed text-muted-foreground">
				{t("shell.noChats", "No chats yet. Start one with New chat.")}
			</p>
		);
	return (
		<DropdownMenuGroup className="max-h-[min(60vh,28rem)] overflow-y-auto">
			{waiting.map((item) => (
				<RailWaitingItem
					key={item.key}
					item={item}
					directory={shell.directory}
				/>
			))}
			{recent.map((chat) => (
				<RailChatItem key={chat.id} chat={chat} active={chat.id === activeId} />
			))}
		</DropdownMenuGroup>
	);
}

/**
 * The collapsed rail's Chats button, with the chat activity badge. Its menu beside the rail lists
 * what waits on you and the latest chats, pinned ones first; All chats opens the sidebar.
 */
export function RailChats() {
	const { t } = useTranslation("nav");
	const { setOpen } = useSidebar();
	const pathname = usePathname();
	const params = useSearchParams();
	const onChatPage = pathname === CHAT_ROUTE;
	const label = t("shell.chats", "Chats");
	return (
		<SidebarMenu className="hidden group-data-[collapsible=icon]:flex">
			<SidebarMenuItem>
				<DropdownMenu modal={false}>
					<DropdownMenuTrigger asChild>
						<SidebarMenuButton
							tooltip={label}
							isActive={onChatPage}
							className="relative data-[state=open]:bg-sidebar-accent"
						>
							<MessagesSquare />
							<span>{label}</span>
							<BotsNavBadge className="absolute top-0 right-0 h-3.5 min-w-3.5 px-0.5 text-[8px] ring-sidebar" />
						</SidebarMenuButton>
					</DropdownMenuTrigger>
					<DropdownMenuContent
						side="right"
						align="start"
						sideOffset={8}
						className="w-72 rounded-xl p-1.5"
					>
						<DropdownMenuLabel className="px-2 text-xs font-semibold text-muted-foreground">
							{label}
						</DropdownMenuLabel>
						<RailChatItems
							conversation={onChatPage ? params.get("conversation") : null}
							bot={onChatPage ? params.get("bot") : null}
						/>
						<DropdownMenuSeparator />
						<DropdownMenuItem className={ITEM} onSelect={() => setOpen(true)}>
							{t("shell.allChats", "All chats")}
						</DropdownMenuItem>
					</DropdownMenuContent>
				</DropdownMenu>
			</SidebarMenuItem>
		</SidebarMenu>
	);
}
