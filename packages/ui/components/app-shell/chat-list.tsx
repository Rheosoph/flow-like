"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ArrowUpToLine,
	MoreHorizontal,
	Pencil,
	Pin,
	PinOff,
	Trash2,
} from "lucide-react";
import { usePathname, useSearchParams } from "next/navigation";
import {
	type ReactNode,
	memo,
	useCallback,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { useDeleteConversation } from "../../hooks/use-inbox";
import { usePinnedBots } from "../../hooks/use-pins";
import { useClientRouter } from "../../lib/client-navigation";
import { cn } from "../../lib/utils";
import {
	CHAT_ROUTE,
	type IBotChat,
	botChatRoute,
	newChatRoute,
} from "../../state/global-chat/bot-chats";
import { botVisibilityKey } from "../bots-tab/bot-visibility-model";
import type { ConversationListContext } from "../bots-tab/conversation-timeline";
import { DROPDOWN_KIT, type MenuItems } from "../bots-tab/row-menu";
import type { CrewDirectory } from "../bots-tab/use-crew-directory";
import { RenameChatDialog } from "../global-chat/rename-chat-dialog";
import type { GlobalChatBotView } from "../global-chat/use-global-chat-bot";
import { useLongPress } from "../interfaces/chat-default/message-touch-menu";
import {
	AlertDialog,
	AlertDialogAction,
	AlertDialogCancel,
	AlertDialogContent,
	AlertDialogDescription,
	AlertDialogFooter,
	AlertDialogHeader,
	AlertDialogTitle,
} from "../ui/alert-dialog";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import {
	SidebarGroup,
	SidebarMenu,
	SidebarMenuAction,
	SidebarMenuButton,
	SidebarMenuItem,
} from "../ui/sidebar";
import { ShellChatFace } from "./chat-face";
import {
	NeedTag,
	WaitingContent,
	WaitingDialog,
	useNeedLabel,
	useWaitingDialog,
	useWaitingView,
} from "./chat-needs";
import { ChatsHeader } from "./chats-header";
import {
	ConversationMenuScope,
	useConversationRowMenu,
} from "./conversation-menu-slot";
import {
	ChatActionSheet,
	type ChatSheetTarget,
} from "./mobile/chat-action-sheet";
import {
	type IShellChat,
	type ShellChatGroupId,
	groupShellChats,
	openShellChatId,
} from "./shell-chats-model";
import { ShellLink } from "./shell-link";
import { SidebarRowMenu } from "./sidebar-row-menu";
import { useChatPinActions } from "./use-chat-pin-actions";
import { useShellBots } from "./use-shell-bots";
import { type ShellWaiting, useShellChats } from "./use-shell-chats";

export interface IChatTarget {
	chat: IBotChat;
	title: string;
}

function errorText(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

function useGroupLabel(): (id: ShellChatGroupId) => string {
	const { t } = useTranslation("nav");
	return useCallback(
		(id: ShellChatGroupId) => {
			switch (id) {
				case "needs":
					return t("shell.needsYou", "Needs you");
				case "pinned":
					return t("shell.pinnedChats", "Pinned chats");
				case "today":
					return t("shell.today", "Today");
				case "week":
					return t("shell.thisWeek", "This week");
				case "older":
					return t("shell.older", "Older");
			}
		},
		[t],
	);
}

function ChatGroup({
	id,
	label,
	children,
}: Readonly<{ id: ShellChatGroupId; label: string; children: ReactNode }>) {
	return (
		<section aria-label={label}>
			{id !== "pinned" && (
				<div
					aria-hidden
					className={cn(
						"px-2 pt-3 pb-1 text-[11px] font-medium",
						id === "needs" ? "text-primary" : "text-sidebar-foreground/50",
					)}
				>
					{label}
				</div>
			)}
			<SidebarMenu className="gap-px">{children}</SidebarMenu>
		</section>
	);
}

/** What a row's menus and the phone's action sheet do, one stable set for the whole list. */
interface RowActions {
	togglePinBot: (key: string, name: string, pinned: boolean) => void;
	togglePinChat: (chat: IBotChat) => void;
	rename: (target: IChatTarget) => void;
	remove: (target: IChatTarget) => void;
	openSheet: (target: ChatSheetTarget) => void;
}

/** An own bot's chat: pin the bot or the chat, rename or delete the chat. */
function useBotChatItems({
	chat,
	bot,
	title,
	botPinned,
	actions,
}: Readonly<{
	chat: IBotChat;
	bot: GlobalChatBotView;
	title: string;
	botPinned: boolean;
	actions: RowActions;
}>): MenuItems {
	const { t } = useTranslation("nav");
	const botKey = bot.bot ? botVisibilityKey(bot.bot) : null;
	return (kit) => (
		<>
			{botKey && (
				<kit.Item
					onSelect={() => actions.togglePinBot(botKey, bot.name, !botPinned)}
				>
					{botPinned ? <PinOff /> : <Pin />}
					{botPinned
						? t("shell.unpinBot", "Unpin {{bot}}", { bot: bot.name })
						: t("shell.pinBot", "Pin {{bot}} to the sidebar", {
								bot: bot.name,
							})}
				</kit.Item>
			)}
			<kit.Item onSelect={() => actions.togglePinChat(chat)}>
				<ArrowUpToLine />
				{chat.pinnedAt
					? t("shell.unpinChat", "Unpin chat")
					: t("shell.pinChat", "Pin chat to top")}
			</kit.Item>
			<kit.Item onSelect={() => actions.rename({ chat, title })}>
				<Pencil />
				{t("shell.rename", "Rename")}
			</kit.Item>
			<kit.Separator />
			<kit.Item
				className="text-destructive focus:text-destructive"
				onSelect={() => actions.remove({ chat, title })}
			>
				<Trash2 className="text-destructive" />
				{t("shell.deleteChat", "Delete chat")}
			</kit.Item>
		</>
	);
}

function RowDropdown({
	title,
	items,
	onOpenChange,
}: Readonly<{
	title: string;
	items: MenuItems;
	onOpenChange?: (open: boolean) => void;
}>) {
	const { t } = useTranslation("nav");
	return (
		<DropdownMenu modal={false} onOpenChange={onOpenChange}>
			<DropdownMenuTrigger asChild>
				<SidebarMenuAction
					showOnHover
					aria-label={t("shell.chatMenu", "More for {{title}}", { title })}
				>
					<MoreHorizontal />
				</SidebarMenuAction>
			</DropdownMenuTrigger>
			<DropdownMenuContent side="right" align="start" className="w-60">
				{items(DROPDOWN_KIT)}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

const noop = () => {};

/**
 * One chat as a single line: its face, title, and a pin, an unread dot or what waits in it.
 * Right-click and ⋯ open `items`. On a phone holding the row calls `onOpenSheet`, and ⋯ is
 * only there for keyboards and screen readers.
 */
function ChatRowFrame({
	chat,
	active,
	items,
	onMenuOpenChange,
	onOpenSheet,
}: Readonly<{
	chat: IShellChat;
	active: boolean;
	items: MenuItems;
	onMenuOpenChange?: (open: boolean) => void;
	onOpenSheet?: () => void;
}>) {
	const { t } = useTranslation("nav");
	const needLabel = useNeedLabel();
	const unread = chat.unreadCount > 0 && !active && !chat.need;
	const holdRef = useRef<HTMLDivElement | null>(null);
	useLongPress(holdRef, Boolean(onOpenSheet), onOpenSheet ?? noop);
	const button = (
		<SidebarMenuButton
			asChild
			isActive={active}
			className={cn(
				onOpenSheet && "h-10 select-none [-webkit-touch-callout:none]",
			)}
		>
			<ShellLink
				href={botChatRoute(chat.id)}
				aria-current={active ? "page" : undefined}
			>
				<ShellChatFace face={chat.face} title={chat.title} />
				<span
					className={cn(
						"min-w-0 flex-1 truncate",
						chat.need && "text-sidebar-foreground",
						unread && "font-semibold text-sidebar-foreground",
					)}
				>
					{chat.title}
				</span>
				{chat.need ? (
					<NeedTag>{needLabel(chat.need)}</NeedTag>
				) : (
					chat.pinnedAt && (
						<Pin
							aria-hidden
							className="size-3! shrink-0 fill-current text-sidebar-foreground/40"
						/>
					)
				)}
				{unread && (
					<span className="size-2 shrink-0 rounded-full bg-primary">
						<span className="sr-only">{t("shell.unread", "Unread")}</span>
					</span>
				)}
			</ShellLink>
		</SidebarMenuButton>
	);
	return (
		<SidebarMenuItem>
			{onOpenSheet ? (
				<>
					<div ref={holdRef} className="contents">
						{button}
					</div>
					<SidebarMenuAction
						aria-label={t("shell.chatMenu", "More for {{title}}", {
							title: chat.title,
						})}
						onClick={onOpenSheet}
						className="pointer-events-none top-0! right-0 aspect-auto h-full w-11 rounded-lg bg-sidebar text-sidebar-foreground/70 opacity-0 after:hidden focus-visible:pointer-events-auto focus-visible:opacity-100 [&>svg]:size-4.5"
					>
						<MoreHorizontal />
					</SidebarMenuAction>
				</>
			) : (
				<>
					<SidebarRowMenu items={items} onOpenChange={onMenuOpenChange}>
						{button}
					</SidebarRowMenu>
					<RowDropdown
						title={chat.title}
						items={items}
						onOpenChange={onMenuOpenChange}
					/>
				</>
			)}
		</SidebarMenuItem>
	);
}

interface BotChatRowProps {
	chat: IShellChat;
	botChat: IBotChat;
	bot: GlobalChatBotView;
	active: boolean;
	botPinned: boolean;
	phone: boolean;
	actions: RowActions;
}

const BotChatRow = memo(function BotChatRow({
	chat,
	botChat,
	bot,
	active,
	botPinned,
	phone,
	actions,
}: Readonly<BotChatRowProps>) {
	const items = useBotChatItems({
		chat: botChat,
		bot,
		title: chat.title,
		botPinned,
		actions,
	});
	return (
		<ChatRowFrame
			chat={chat}
			active={active}
			items={items}
			onOpenSheet={
				phone
					? () =>
							actions.openSheet({
								type: "bot",
								chat: botChat,
								title: chat.title,
								bot,
							})
					: undefined
			}
		/>
	);
});

/** Any other conversation: its menu is the list's one conversation menu, pointed at it on opening. */
const ConversationChatRow = memo(function ConversationChatRow({
	chat,
	active,
	phone,
	actions,
}: Readonly<{
	chat: IShellChat;
	active: boolean;
	phone: boolean;
	actions: RowActions;
}>) {
	const menu = useConversationRowMenu(chat.conversation);
	return (
		<ChatRowFrame
			chat={chat}
			active={active}
			items={menu.items}
			onMenuOpenChange={menu.onOpenChange}
			onOpenSheet={
				phone
					? () => {
							menu.aim();
							actions.openSheet({ type: "conversation", chat });
						}
					: undefined
			}
		/>
	);
});

/** An invitation, request or question waiting on the reader; it opens its card or its chat. */
function WaitingRow({
	item,
	directory,
	phone,
}: Readonly<{
	item: ShellWaiting;
	directory: CrewDirectory;
	phone: boolean;
}>) {
	const view = useWaitingView(item, directory);
	const show = useWaitingDialog((state) => state.show);
	const height = phone ? "h-10" : undefined;
	return (
		<SidebarMenuItem>
			{view.href ? (
				<SidebarMenuButton asChild className={height}>
					<ShellLink href={view.href}>
						<WaitingContent view={view} />
					</ShellLink>
				</SidebarMenuButton>
			) : (
				<SidebarMenuButton
					type="button"
					className={height}
					onClick={() => show(item.key)}
				>
					<WaitingContent view={view} />
				</SidebarMenuButton>
			)}
		</SidebarMenuItem>
	);
}

function DeleteChatDialog({
	target,
	open,
	openConversation,
	onClose,
}: Readonly<{
	target: IChatTarget | null;
	open: boolean;
	openConversation: string | null;
	onClose: () => void;
}>) {
	const { t } = useTranslation("nav");
	const { t: common } = useTranslation("common");
	const router = useClientRouter();
	const remove = useDeleteConversation();
	const confirm = () => {
		if (!target || remove.isPending) return;
		const { conversationId, botId } = target.chat;
		remove.mutate(conversationId, {
			onSuccess: () => {
				onClose();
				if (conversationId === openConversation)
					router.push(newChatRoute(botId));
			},
			onError: (error) =>
				toast.error(
					t("shell.deleteFailed", "Could not delete the chat: {{error}}", {
						error: errorText(error),
					}),
				),
		});
	};
	return (
		<AlertDialog
			open={open}
			onOpenChange={(next) => {
				if (!next && !remove.isPending) onClose();
			}}
		>
			<AlertDialogContent>
				<AlertDialogHeader>
					<AlertDialogTitle>
						{t("shell.deleteTitle", "Delete this chat?")}
					</AlertDialogTitle>
					<AlertDialogDescription>
						{t(
							"shell.deleteDescription",
							"“{{title}}” and its messages are removed. This can't be undone.",
							{ title: target?.title ?? "" },
						)}
					</AlertDialogDescription>
				</AlertDialogHeader>
				<AlertDialogFooter>
					<AlertDialogCancel disabled={remove.isPending}>
						{common("cancel", "Cancel")}
					</AlertDialogCancel>
					<AlertDialogAction
						disabled={remove.isPending}
						onClick={(event) => {
							event.preventDefault();
							confirm();
						}}
						className="bg-destructive text-destructive-foreground hover:bg-destructive/90"
					>
						{t("shell.deleteChat", "Delete chat")}
					</AlertDialogAction>
				</AlertDialogFooter>
			</AlertDialogContent>
		</AlertDialog>
	);
}

function useDialogTarget<T>() {
	const [state, setState] = useState<{ target: T | null; open: boolean }>({
		target: null,
		open: false,
	});
	const show = useCallback((target: T) => setState({ target, open: true }), []);
	const setOpen = useCallback(
		(open: boolean) => setState((current) => ({ ...current, open })),
		[],
	);
	return { ...state, show, setOpen };
}

/** The chat the chat page shows, by its `conversation` or `bot` parameter. */
function useOpenChatId(chats: readonly IShellChat[]): string | null {
	const pathname = usePathname();
	const params = useSearchParams();
	const onChatPage = pathname === CHAT_ROUTE;
	const conversation = onChatPage ? params.get("conversation") : null;
	const bot = onChatPage ? params.get("bot") : null;
	return useMemo(
		() => openShellChatId(chats, { conversation, bot }),
		[bot, chats, conversation],
	);
}

/**
 * Every conversation of the reader in one list, like a chat app's: what waits on them first,
 * then pinned chats, then by last activity. Chats with their own bots keep the bot's actions in
 * ⋯ and on right-click; every other conversation gets its usual options. On a phone ⋯ opens the
 * same actions as a bottom sheet.
 */
export function ShellChatList({
	phone = false,
}: Readonly<{ phone?: boolean }>) {
	const { t } = useTranslation("nav");
	const shell = useShellChats();
	const { describe } = useShellBots();
	const pinnedBots = usePinnedBots();
	const { togglePinBot, togglePinChat } = useChatPinActions();
	const router = useClientRouter();
	const activeId = useOpenChatId(shell.chats);
	const groups = useMemo(() => groupShellChats(shell.chats), [shell.chats]);
	const bots = useMemo(
		() =>
			new Map(
				shell.chats.flatMap((chat) =>
					chat.botChat
						? [[chat.botChat.botId, describe(chat.botChat.botId)] as const]
						: [],
				),
			),
		[describe, shell.chats],
	);
	const groupLabel = useGroupLabel();
	const renaming = useDialogTarget<IChatTarget>();
	const deleting = useDialogTarget<IChatTarget>();
	const sheet = useDialogTarget<ChatSheetTarget>();
	const actions = useMemo<RowActions>(
		() => ({
			togglePinBot,
			togglePinChat,
			rename: renaming.show,
			remove: deleting.show,
			openSheet: sheet.show,
		}),
		[deleting.show, renaming.show, sheet.show, togglePinBot, togglePinChat],
	);
	const leave = useCallback(
		(conversationId: string) => {
			if (conversationId === activeId) router.push(newChatRoute());
		},
		[activeId, router],
	);
	const listContext = useMemo<ConversationListContext>(
		() => ({
			me: shell.me,
			text: shell.text,
			directory: shell.directory,
			selectedConversationId: activeId,
			onOpen: (conversationId) => router.push(botChatRoute(conversationId)),
			onLeave: leave,
		}),
		[activeId, leave, router, shell.directory, shell.me, shell.text],
	);
	const botPinned = (bot: GlobalChatBotView | undefined) =>
		bot?.bot ? pinnedBots.isPinned(botVisibilityKey(bot.bot)) : false;
	const needs = groups.find((group) => group.id === "needs")?.chats ?? [];
	const rest = groups.filter((group) => group.id !== "needs");
	const empty =
		!shell.isLoading && shell.chats.length === 0 && shell.waiting.length === 0;

	const row = (chat: IShellChat) => {
		const active = chat.id === activeId;
		if (!chat.botChat)
			return (
				<ConversationChatRow
					key={chat.id}
					chat={chat}
					active={active}
					phone={phone}
					actions={actions}
				/>
			);
		const bot = bots.get(chat.botChat.botId) ?? describe(chat.botChat.botId);
		return (
			<BotChatRow
				key={chat.id}
				chat={chat}
				botChat={chat.botChat}
				bot={bot}
				active={active}
				botPinned={botPinned(bot)}
				phone={phone}
				actions={actions}
			/>
		);
	};

	return (
		<ConversationMenuScope
			conversations={shell.conversations}
			context={listContext}
		>
			<SidebarGroup className="pt-1 group-data-[collapsible=icon]:hidden">
				<ChatsHeader
					conversations={shell.conversations}
					me={shell.me}
					bots={shell.bots}
					hasCrew={shell.mode !== "guest"}
				/>
				{(shell.waiting.length > 0 || needs.length > 0) && (
					<ChatGroup id="needs" label={groupLabel("needs")}>
						{shell.waiting.map((item) => (
							<WaitingRow
								key={item.key}
								item={item}
								directory={shell.directory}
								phone={phone}
							/>
						))}
						{needs.map(row)}
					</ChatGroup>
				)}
				{rest.map((group) => (
					<ChatGroup key={group.id} id={group.id} label={groupLabel(group.id)}>
						{group.chats.map(row)}
					</ChatGroup>
				))}
				{empty && (
					<p className="px-2 pt-1 text-xs leading-relaxed text-sidebar-foreground/60">
						{t("shell.noChats", "No chats yet. Start one with New chat.")}
					</p>
				)}
				{phone && !empty && (
					<p className="m-0 px-2 pt-3 pb-1 text-xs leading-relaxed text-sidebar-foreground/50">
						{t(
							"shell.holdChatHint",
							"Hold a chat to pin its bot, rename or delete it.",
						)}
					</p>
				)}
			</SidebarGroup>
			{renaming.target && (
				<RenameChatDialog
					key={renaming.target.chat.conversationId}
					open={renaming.open}
					onOpenChange={renaming.setOpen}
					conversation={{
						id: renaming.target.chat.conversationId,
						title: renaming.target.chat.title,
					}}
					botName={
						bots.get(renaming.target.chat.botId)?.name ?? renaming.target.title
					}
				/>
			)}
			<DeleteChatDialog
				target={deleting.target}
				open={deleting.open}
				openConversation={activeId}
				onClose={() => deleting.setOpen(false)}
			/>
			<WaitingDialog
				waiting={shell.waiting}
				org={shell.org}
				directory={shell.directory}
				onDismissTeam={shell.dismissTeamInvitation}
			/>
			{phone && (
				<ChatActionSheet
					target={sheet.target}
					open={sheet.open}
					onOpenChange={sheet.setOpen}
					botPinned={
						sheet.target?.type === "bot" ? botPinned(sheet.target.bot) : false
					}
					onTogglePinBot={togglePinBot}
					onTogglePinChat={togglePinChat}
					onRename={renaming.show}
					onDelete={deleting.show}
				/>
			)}
		</ConversationMenuScope>
	);
}
