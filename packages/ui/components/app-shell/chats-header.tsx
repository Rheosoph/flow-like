"use client";

import { useTranslation } from "@flow-like/locales";
import { EyeOff, MoreHorizontal, Star } from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import { useClientRouter } from "../../lib/client-navigation";
import type { IBot } from "../../state/backend-state/bot-state";
import type { IConversation } from "../../state/backend-state/inbox-state";
import { botChatRoute } from "../../state/global-chat/bot-chats";
import { BotVisibilityDialog } from "../bots-tab/bot-visibility-dialog";
import { useCrewMembers } from "../bots-tab/crew-grid";
import { crewPrincipalIds } from "../bots-tab/crew-model";
import { requestMessageJump } from "../bots-tab/message-jump";
import { StarredMessagesDialog } from "../bots-tab/message-marks";
import { useConversationText } from "../bots-tab/use-conversation-text";
import { useCrewDirectory } from "../bots-tab/use-crew-directory";
import { BotsNavBadge } from "../global-chat/bots-nav-badge";
import { Button } from "../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { useSidebar } from "../ui/sidebar";

type HeaderDialog = "starred" | "visibility";

/** Every starred message of the reader; picking one opens its chat there. */
function StarredDialog({
	conversations,
	me,
	bots,
	onClose,
}: Readonly<{
	conversations: readonly IConversation[];
	me: string | null;
	bots: readonly IBot[] | undefined;
	onClose: () => void;
}>) {
	const router = useClientRouter();
	const { isMobile, setOpenMobile } = useSidebar();
	const principalIds = useMemo(
		() => crewPrincipalIds(conversations),
		[conversations],
	);
	const directory = useCrewDirectory(principalIds, { me, bots });
	const text = useConversationText(directory, me);
	const open = useCallback(
		(conversationId: string, messageId: string) => {
			requestMessageJump(conversationId, messageId);
			if (isMobile) setOpenMobile(false);
			router.push(botChatRoute(conversationId));
		},
		[isMobile, router, setOpenMobile],
	);
	return (
		<StarredMessagesDialog
			open
			onOpenChange={(next) => {
				if (!next) onClose();
			}}
			conversations={conversations}
			text={text}
			onOpen={open}
		/>
	);
}

function VisibilityDialog({
	bots,
	onClose,
}: Readonly<{ bots: readonly IBot[]; onClose: () => void }>) {
	const members = useCrewMembers(bots);
	return (
		<BotVisibilityDialog
			members={members}
			onOpenChange={(next) => {
				if (!next) onClose();
			}}
		/>
	);
}

/**
 * The Chats heading with the chat activity badge, and a ⋯ menu for the starred messages and the
 * bots this profile shows. Without a crew (a guest) there is no menu.
 */
export function ChatsHeader({
	conversations,
	me,
	bots,
	hasCrew,
}: Readonly<{
	conversations: readonly IConversation[];
	me: string | null;
	bots: readonly IBot[] | undefined;
	hasCrew: boolean;
}>) {
	const { t } = useTranslation("nav");
	const { t: tb } = useTranslation("bots");
	const [dialog, setDialog] = useState<HeaderDialog | null>(null);
	const close = useCallback(() => setDialog(null), []);
	return (
		<>
			<div className="flex h-8 items-center gap-1.5 pr-1 pl-2">
				<h2 className="text-xs font-semibold text-sidebar-foreground/60">
					{t("shell.chats", "Chats")}
				</h2>
				<BotsNavBadge />
				{hasCrew && (
					<DropdownMenu modal={false}>
						<DropdownMenuTrigger asChild>
							<Button
								type="button"
								variant="ghost"
								size="icon"
								aria-label={t("shell.chatsMenu", "Chat list options")}
								className="ml-auto size-6 text-sidebar-foreground/60 hover:bg-sidebar-accent hover:text-sidebar-foreground data-[state=open]:bg-sidebar-accent [&_svg]:size-4"
							>
								<MoreHorizontal />
							</Button>
						</DropdownMenuTrigger>
						<DropdownMenuContent side="bottom" align="end" className="w-56">
							<DropdownMenuItem onSelect={() => setDialog("starred")}>
								<Star />
								{tb("crew.marks.starredTitle", "Starred messages")}
							</DropdownMenuItem>
							{bots && (
								<DropdownMenuItem onSelect={() => setDialog("visibility")}>
									<EyeOff />
									{tb("crew.visibility.title", "Bots in this profile")}
								</DropdownMenuItem>
							)}
						</DropdownMenuContent>
					</DropdownMenu>
				)}
			</div>
			{dialog === "starred" && (
				<StarredDialog
					conversations={conversations}
					me={me}
					bots={bots}
					onClose={close}
				/>
			)}
			{dialog === "visibility" && bots && (
				<VisibilityDialog bots={bots} onClose={close} />
			)}
		</>
	);
}
