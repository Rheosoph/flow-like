"use client";

import { useTranslation } from "@flow-like/locales";
import { type RefObject, useCallback, useRef, useState } from "react";
import { toast } from "sonner";
import { useDictation } from "../../../hooks/use-dictation";
import { useStartBotChat } from "../../../state/global-chat/bot-chats";
import { PhonePlusSheet } from "../../app-shell/mobile/phone-plus-sheet";
import {
	ChatBox,
	type ChatBoxRef,
	type ISendMessageFunction,
} from "../../interfaces/chat-default/chatbox";
import { ModelModeChip, chatBotTakesModelChoice } from "../../models";
import type { StartBot } from "./use-start-bots";

const NO_TOOLS: string[] = [];

/**
 * The start page's composer: the first message, with files, opens a new chat with `bot`. On a
 * phone the model sits in the header picker and "+" opens a sheet.
 */
export function StartComposer({
	bot,
	phone = false,
	composerRef,
}: Readonly<{
	bot?: StartBot;
	phone?: boolean;
	/** Lets the page focus the composer, as Home does after a bot is picked. */
	composerRef?: RefObject<ChatBoxRef | null>;
}>) {
	const { t } = useTranslation("chat");
	const startChat = useStartBotChat();
	const dictate = useDictation({ enabled: Boolean(bot), bot: bot?.member.bot });
	const ownComposer = useRef<ChatBoxRef>(null);
	const composer = composerRef ?? ownComposer;
	const [plusOpen, setPlusOpen] = useState(false);
	const name = bot?.member.name ?? "";
	const openPlus = useCallback(() => setPlusOpen(true), []);

	const send = useCallback<ISendMessageFunction>(
		async (content, files, _tools, audioFile) => {
			if (!bot) return;
			const attached = audioFile ? [...(files ?? []), audioFile] : files;
			try {
				await startChat({
					botId: bot.chatId,
					prompt: content,
					files: attached,
				});
			} catch (error) {
				toast.error(
					t("start.composer.failed", "Couldn't start the chat with {{name}}.", {
						name,
					}),
					{ description: error instanceof Error ? error.message : undefined },
				);
				throw error;
			}
		},
		[bot, name, startChat, t],
	);

	return (
		<>
			<ChatBox
				ref={composer}
				onSendMessage={send}
				fileUpload
				audioInput
				voiceMode="stt"
				dictate={dictate}
				availableTools={NO_TOOLS}
				defaultActiveTools={NO_TOOLS}
				sendDisabled={!bot}
				placeholder={t("start.composer.placeholder", "Ask {{name}}", { name })}
				onAttach={phone ? openPlus : undefined}
				actions={
					bot && !phone ? (
						<ModelModeChip bot={bot.member.bot} botName={name} side="bottom" />
					) : undefined
				}
			/>
			{phone && (
				<PhonePlusSheet
					open={plusOpen}
					onOpenChange={setPlusOpen}
					composer={composer}
					chooseModel={Boolean(bot) && chatBotTakesModelChoice(bot?.member.bot)}
				/>
			)}
		</>
	);
}
