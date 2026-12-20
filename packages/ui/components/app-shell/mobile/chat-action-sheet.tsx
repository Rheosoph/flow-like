"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowUpToLine, Pencil, Pin, PinOff, Trash2 } from "lucide-react";
import { type ReactNode, createContext, useContext } from "react";
import { cn } from "../../../lib/utils";
import type { IBotChat } from "../../../state/global-chat/bot-chats";
import { botVisibilityKey } from "../../bots-tab/bot-visibility-model";
import type { MenuItems, MenuKit } from "../../bots-tab/row-menu";
import type { GlobalChatBotView } from "../../global-chat/use-global-chat-bot";
import { ShellChatFace } from "../chat-face";
import type { IChatTarget } from "../chat-list";
import { ConversationMenuItems } from "../conversation-menu-slot";
import { ShellBotFace } from "../shell-bot-face";
import type { IShellChat, ShellChatKind } from "../shell-chats-model";
import { PHONE_ROW, PhoneSheet, PhoneSheetSeparator } from "./phone-sheet";

/**
 * A chat row's ⋯ on a phone: an own bot's chat with its bot, or any other conversation, whose
 * options come from the list's conversation menu.
 */
export type ChatSheetTarget =
	| { type: "bot"; chat: IBotChat; title: string; bot: GlobalChatBotView }
	| { type: "conversation"; chat: IShellChat };

export interface ChatActionSheetProps {
	target: ChatSheetTarget | null;
	open: boolean;
	onOpenChange: (open: boolean) => void;
	botPinned: boolean;
	onTogglePinBot: (key: string, name: string, pinned: boolean) => void;
	onTogglePinChat: (chat: IBotChat) => void;
	onRename: (target: IChatTarget) => void;
	onDelete: (target: IChatTarget) => void;
}

const CloseSheet = createContext<() => void>(() => undefined);

/** A menu item as a sheet row: it closes the sheet before it runs, so its dialog opens on top. */
function SheetItem({
	onSelect,
	disabled,
	className,
	children,
}: Readonly<{
	onSelect?: (event: Event) => void;
	disabled?: boolean;
	className?: string;
	children?: ReactNode;
}>) {
	const close = useContext(CloseSheet);
	return (
		<button
			type="button"
			disabled={disabled}
			onClick={(event) => {
				close();
				onSelect?.(event.nativeEvent);
			}}
			className={cn(PHONE_ROW, className)}
		>
			{children}
		</button>
	);
}

const SHEET_KIT: MenuKit = { Item: SheetItem, Separator: PhoneSheetSeparator };

/** A menu's `items` as a phone sheet, for what a long press opens. */
export function PhoneMenuSheet({
	open,
	onOpenChange,
	title,
	items,
}: Readonly<{
	open: boolean;
	onOpenChange: (open: boolean) => void;
	title: string;
	items: MenuItems;
}>) {
	return (
		<PhoneSheet open={open} onOpenChange={onOpenChange} title={title}>
			<CloseSheet.Provider value={() => onOpenChange(false)}>
				{items(SHEET_KIT)}
			</CloseSheet.Provider>
		</PhoneSheet>
	);
}

function SheetHeading({
	face,
	title,
	subtitle,
}: Readonly<{ face: ReactNode; title: string; subtitle: string }>) {
	return (
		<div className="flex items-center gap-3 px-2 pt-1 pb-3">
			{face}
			<span className="flex min-w-0 flex-col leading-snug">
				<span className="truncate text-[15px] font-semibold">{title}</span>
				<span className="truncate text-[13px] text-muted-foreground">
					{subtitle}
				</span>
			</span>
		</div>
	);
}

function useKindLabel(): (kind: ShellChatKind) => string {
	const { t } = useTranslation("nav");
	return (kind) => {
		switch (kind) {
			case "group":
				return t("shell.kind.group", "Group chat");
			case "teamBot":
				return t("shell.kind.teamBot", "A colleague's bot");
			default:
				return t("shell.kind.direct", "Direct message");
		}
	};
}

function BotChatActions({
	target,
	botPinned,
	run,
	onTogglePinBot,
	onTogglePinChat,
	onRename,
	onDelete,
}: Readonly<
	Omit<ChatActionSheetProps, "target" | "open" | "onOpenChange"> & {
		target: Extract<ChatSheetTarget, { type: "bot" }>;
		run: (action: () => void) => void;
	}
>) {
	const { t } = useTranslation("nav");
	const { title, bot, chat } = target;
	const botKey = bot.bot ? botVisibilityKey(bot.bot) : null;
	return (
		<>
			<SheetHeading
				face={
					<span className="flex size-8.5 shrink-0 items-center justify-center overflow-hidden rounded-full bg-muted">
						<ShellBotFace appearance={bot.appearance} size={34} />
					</span>
				}
				title={title}
				subtitle={t("mobile.chat.with", "Chat with {{bot}}", {
					bot: bot.name,
				})}
			/>
			{botKey && (
				<button
					type="button"
					onClick={() =>
						run(() => onTogglePinBot(botKey, bot.name, !botPinned))
					}
					className={cn(PHONE_ROW, "min-h-13 bg-muted py-1.5")}
				>
					{botPinned ? <PinOff aria-hidden /> : <Pin aria-hidden />}
					<span className="flex min-w-0 flex-1 flex-col leading-snug">
						{botPinned
							? t("shell.unpinBot", "Unpin {{bot}}", { bot: bot.name })
							: t("mobile.chat.pinBot", "Pin {{bot}} to the menu", {
									bot: bot.name,
								})}
						<span className="text-xs text-muted-foreground">
							{botPinned
								? t("mobile.chat.unpinBotHint", "Removes the bot from Pinned")
								: t(
										"mobile.chat.pinBotHint",
										"Starts a chat with {{bot}} in one tap",
										{ bot: bot.name },
									)}
						</span>
					</span>
				</button>
			)}
			<button
				type="button"
				onClick={() => run(() => onTogglePinChat(chat))}
				className={PHONE_ROW}
			>
				<ArrowUpToLine aria-hidden />
				{chat.pinnedAt
					? t("shell.unpinChat", "Unpin chat")
					: t("shell.pinChat", "Pin chat to top")}
			</button>
			<button
				type="button"
				onClick={() => run(() => onRename({ chat, title }))}
				className={PHONE_ROW}
			>
				<Pencil aria-hidden />
				{t("shell.rename", "Rename")}
			</button>
			<button
				type="button"
				onClick={() => run(() => onDelete({ chat, title }))}
				className={cn(PHONE_ROW, "text-destructive")}
			>
				<Trash2 aria-hidden />
				{t("shell.deleteChat", "Delete chat")}
			</button>
		</>
	);
}

/**
 * A chat's ⋯ on a phone. An own bot's chat pins its bot or the chat, renames or deletes it; any
 * other conversation shows its usual options, as its row's menu does on a computer.
 */
export function ChatActionSheet({
	target,
	open,
	onOpenChange,
	...actions
}: Readonly<ChatActionSheetProps>) {
	const kindLabel = useKindLabel();
	const close = () => onOpenChange(false);
	const run = (action: () => void) => {
		close();
		action();
	};
	const title =
		target?.type === "bot" ? target.title : (target?.chat.title ?? "");
	return (
		<PhoneSheet open={open} onOpenChange={onOpenChange} title={title}>
			{target?.type === "bot" && (
				<BotChatActions target={target} run={run} {...actions} />
			)}
			{target?.type === "conversation" && (
				<CloseSheet.Provider value={close}>
					<SheetHeading
						face={
							<ShellChatFace
								face={target.chat.face}
								title={target.chat.title}
								size={34}
							/>
						}
						title={target.chat.title}
						subtitle={kindLabel(target.chat.kind)}
					/>
					<ConversationMenuItems
						conversationId={target.chat.id}
						kit={SHEET_KIT}
					/>
				</CloseSheet.Provider>
			)}
		</PhoneSheet>
	);
}
