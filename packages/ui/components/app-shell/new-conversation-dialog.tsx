"use client";

import { useCallback, useMemo } from "react";
import { useBots } from "../../hooks/use-bots";
import { useConversations } from "../../hooks/use-inbox";
import { useClientRouter } from "../../lib/client-navigation";
import {
	botChatRoute,
	botMainChatRoute,
} from "../../state/global-chat/bot-chats";
import {
	NO_CONVERSATIONS,
	useCrewAccount,
	useCrewPickerSource,
} from "../bots-tab/crew-data";
import { recentPeopleIds } from "../bots-tab/crew-model";
import { NewMessageDialog } from "../bots-tab/new-message-dialog";
import { NewRoomDialog } from "../bots-tab/new-room-dialog";
import { useHiddenBots } from "../bots-tab/use-bot-visibility";
import { useCrewDirectory } from "../bots-tab/use-crew-directory";
import { useSidebar } from "../ui/sidebar";

export type NewConversationKind = "group" | "person";

/**
 * New chat's "New group" or "Message a person", mounted only while open: the picker offers the
 * reader's bots and the people they already talk to, and the conversation opens on the chat page.
 */
export function NewConversationDialog({
	kind,
	onClose,
}: Readonly<{ kind: NewConversationKind; onClose: () => void }>) {
	const { me, mode } = useCrewAccount();
	const bots = useBots().data;
	const hiddenBots = useHiddenBots().keys;
	const conversations = useConversations().data ?? NO_CONVERSATIONS;
	const recent = useMemo(
		() => recentPeopleIds(conversations, me),
		[conversations, me],
	);
	const directory = useCrewDirectory(recent, { me, bots });
	const source = useCrewPickerSource(
		{ me, mode, bots, hiddenBots, conversations },
		directory,
	);
	const router = useClientRouter();
	const { isMobile, setOpenMobile } = useSidebar();
	const go = useCallback(
		(href: string) => {
			if (isMobile) setOpenMobile(false);
			router.push(href);
		},
		[isMobile, router, setOpenMobile],
	);
	const onOpenChange = (open: boolean) => {
		if (!open) onClose();
	};
	if (kind === "group")
		return (
			<NewRoomDialog
				open
				onOpenChange={onOpenChange}
				source={source}
				onCreated={(conversationId) => go(botChatRoute(conversationId))}
			/>
		);
	return (
		<NewMessageDialog
			open
			onOpenChange={onOpenChange}
			source={source}
			onPicked={({ bot, conversationId }) => {
				if (conversationId) go(botChatRoute(conversationId));
				else if (bot) go(botMainChatRoute(bot.system ?? bot.id));
			}}
		/>
	);
}
