"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ChevronDown,
	PanelLeft,
	Search,
	SquarePen,
	UserPlus,
	Users,
} from "lucide-react";
import { usePathname, useSearchParams } from "next/navigation";
import { type ComponentProps, type ReactNode, useMemo, useState } from "react";
import type { IProfile } from "../../lib/schema/profile/profile";
import { formatChord } from "../../lib/spotlight/chords";
import { cn } from "../../lib/utils";
import {
	CHAT_ROUTE,
	newChatRoute,
	useBotChats,
} from "../../state/global-chat/bot-chats";
import { useSpotlightStore } from "../../state/spotlight-state";
import { useCrewAccount } from "../bots-tab/crew-data";
import {
	DROPDOWN_KIT,
	type MenuItems,
	type MenuKit,
} from "../bots-tab/row-menu";
import { ProfileAvatar } from "../profile/profile-avatar";
import { Button } from "../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import {
	SidebarMenu,
	SidebarMenuAction,
	SidebarMenuButton,
	SidebarMenuItem,
	useSidebar,
} from "../ui/sidebar";
import { Tooltip, TooltipContent, TooltipTrigger } from "../ui/tooltip";
import {
	NewConversationDialog,
	type NewConversationKind,
} from "./new-conversation-dialog";
import { ShellLink } from "./shell-link";
import { SidebarRowMenu } from "./sidebar-row-menu";

type WorkspaceSwitcherTriggerProps = ComponentProps<
	typeof SidebarMenuButton
> & {
	profile: Pick<IProfile, "id" | "hub" | "icon"> | null | undefined;
	name: string | undefined;
};

/** The workspace's picture and name at the top of the sidebar; opens the host's switcher. */
export function WorkspaceSwitcherTrigger({
	profile,
	name,
	className,
	...props
}: Readonly<WorkspaceSwitcherTriggerProps>) {
	return (
		<SidebarMenuButton
			{...props}
			tooltip={name}
			className={cn(
				"h-9 gap-2 px-1.5 text-[15px] font-semibold text-sidebar-foreground data-[state=open]:bg-sidebar-accent group-data-[collapsible=icon]:p-1!",
				className,
			)}
		>
			<ProfileAvatar className="size-6 shrink-0 rounded-md" profile={profile} />
			<span className="min-w-0 truncate">{name}</span>
			<ChevronDown className="size-3.5! shrink-0 text-sidebar-foreground/60 group-data-[collapsible=icon]:hidden" />
		</SidebarMenuButton>
	);
}

function HeaderIconButton({
	label,
	hint,
	className,
	...props
}: Readonly<ComponentProps<typeof Button> & { label: string; hint?: string }>) {
	return (
		<Tooltip>
			<TooltipTrigger asChild>
				<Button
					{...props}
					type="button"
					variant="ghost"
					size="icon"
					aria-label={label}
					className={cn(
						"size-8 shrink-0 text-sidebar-foreground/70 hover:bg-sidebar-accent hover:text-sidebar-foreground",
						className,
					)}
				/>
			</TooltipTrigger>
			<TooltipContent side="bottom">
				{label}
				{hint && <span className="ml-2 text-muted-foreground">{hint}</span>}
			</TooltipContent>
		</Tooltip>
	);
}

/** Workspace switcher, search and the sidebar toggle (⌘B). */
export function ShellHeader({ switcher }: Readonly<{ switcher: ReactNode }>) {
	const { t } = useTranslation("nav");
	const { open, isMobile, toggleSidebar } = useSidebar();
	const openSpotlight = useSpotlightStore((state) => state.open);
	const toggleLabel = isMobile
		? t("shell.closeSidebar", "Close sidebar")
		: open
			? t("shell.collapseSidebar", "Collapse sidebar")
			: t("shell.expandSidebar", "Expand sidebar");
	return (
		<div className="flex items-center gap-0.5 group-data-[collapsible=icon]:flex-col">
			<SidebarMenu className="min-w-0 flex-1">
				<SidebarMenuItem>{switcher}</SidebarMenuItem>
			</SidebarMenu>
			<HeaderIconButton
				label={t("shell.search", "Search chats and apps")}
				hint={formatChord("mod+k")}
				onClick={() => openSpotlight()}
				className="group-data-[collapsible=icon]:hidden"
			>
				<Search />
			</HeaderIconButton>
			<HeaderIconButton
				label={toggleLabel}
				hint={isMobile ? undefined : formatChord("mod+b")}
				onClick={toggleSidebar}
			>
				<PanelLeft />
			</HeaderIconButton>
		</div>
	);
}

/** The bot of the chat open on the chat page, so New chat stays with it. */
export function useOpenChatBot(): string | null {
	const pathname = usePathname();
	const params = useSearchParams();
	const { chats } = useBotChats();
	const conversation =
		pathname === CHAT_ROUTE ? params.get("conversation") : null;
	const bot = pathname === CHAT_ROUTE ? params.get("bot") : null;
	return useMemo(() => {
		if (conversation)
			return (
				chats.find((chat) => chat.conversationId === conversation)?.botId ??
				null
			);
		return bot;
	}, [chats, conversation, bot]);
}

/** New chat's other ways to start a conversation; people need an account, a group does not. */
export function useNewConversationItems(
	open: (kind: NewConversationKind) => void,
): MenuItems | null {
	const { t } = useTranslation("nav");
	const { mode } = useCrewAccount();
	return useMemo(() => {
		if (mode === "guest") return null;
		return (kit: MenuKit) => (
			<>
				<kit.Item onSelect={() => open("group")}>
					<Users />
					{t("shell.newGroup", "New group")}
				</kit.Item>
				{mode === "account" && (
					<kit.Item onSelect={() => open("person")}>
						<UserPlus />
						{t("shell.messagePerson", "Message a person")}
					</kit.Item>
				)}
			</>
		);
	}, [mode, open, t]);
}

/**
 * Opens the chat start page, with the open chat's bot picked. Its chevron, or a right-click in the
 * rail, starts a group or a chat with a person instead.
 */
export function NewChatButton() {
	const { t } = useTranslation("nav");
	const botId = useOpenChatBot();
	const [dialog, setDialog] = useState<NewConversationKind | null>(null);
	const items = useNewConversationItems(setDialog);
	const label = t("shell.newChat", "New chat");
	const button = (
		<SidebarMenuButton
			asChild
			tooltip={label}
			className="bg-sidebar-accent font-medium text-sidebar-accent-foreground hover:bg-sidebar-accent/80"
		>
			<ShellLink href={newChatRoute(botId)}>
				<SquarePen />
				<span>{label}</span>
			</ShellLink>
		</SidebarMenuButton>
	);
	return (
		<SidebarMenu>
			<SidebarMenuItem>
				{items ? (
					<>
						<SidebarRowMenu items={items}>{button}</SidebarRowMenu>
						<DropdownMenu modal={false}>
							<DropdownMenuTrigger asChild>
								<SidebarMenuAction
									aria-label={t(
										"shell.newChatMenu",
										"More ways to start a chat",
									)}
									className="text-sidebar-accent-foreground/70 hover:bg-sidebar-foreground/10 data-[state=open]:bg-sidebar-foreground/10"
								>
									<ChevronDown />
								</SidebarMenuAction>
							</DropdownMenuTrigger>
							<DropdownMenuContent side="bottom" align="end" className="w-56">
								{items(DROPDOWN_KIT)}
							</DropdownMenuContent>
						</DropdownMenu>
					</>
				) : (
					button
				)}
				{dialog && (
					<NewConversationDialog
						kind={dialog}
						onClose={() => setDialog(null)}
					/>
				)}
			</SidebarMenuItem>
		</SidebarMenu>
	);
}
