"use client";

import { useTranslation } from "@flow-like/locales";
import { useCallback } from "react";
import { toast } from "sonner";
import { useSetConversationPinned } from "../../hooks/use-inbox-marks";
import { useSetBotPinned } from "../../hooks/use-pins";
import type { IBotChat } from "../../state/global-chat/bot-chats";

function errorText(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

/** Pins a chat's bot to the sidebar or the chat to the top of the list, with a toast on failure. */
export function useChatPinActions(): {
	togglePinBot: (key: string, name: string, pinned: boolean) => void;
	togglePinChat: (chat: IBotChat) => void;
} {
	const { t } = useTranslation("nav");
	const setBotPinned = useSetBotPinned();
	const setChatPinned = useSetConversationPinned();
	const togglePinBot = useCallback(
		(key: string, name: string, pinned: boolean) => {
			setBotPinned.mutateAsync({ key, pinned }).catch((error: unknown) =>
				toast.error(
					t(
						"shell.pinBotFailed",
						"Could not change the pin of {{bot}}: {{error}}",
						{
							bot: name,
							error: errorText(error),
						},
					),
				),
			);
		},
		[setBotPinned.mutateAsync, t],
	);
	const togglePinChat = useCallback(
		(chat: IBotChat) => {
			setChatPinned
				.mutateAsync({
					conversationId: chat.conversationId,
					pinned: !chat.pinnedAt,
				})
				.catch((error: unknown) =>
					toast.error(
						t(
							"shell.pinChatFailed",
							"Could not change the chat's pin: {{error}}",
							{
								error: errorText(error),
							},
						),
					),
				);
		},
		[setChatPinned.mutateAsync, t],
	);
	return { togglePinBot, togglePinChat };
}
