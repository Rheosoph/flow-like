"use client";

import { useTranslation } from "@flow-like/locales";
import { useId, useState } from "react";
import { useRenameConversation } from "../../hooks/use-inbox";
import { apiErrorMessage } from "../../lib/api-error";
import type { IConversation } from "../../state/backend-state/inbox-state";

/** The chat a rename dialog names: its id and current title. */
export type RenamedChat = Pick<IConversation, "id" | "title">;
import { CHAT_TITLE_MAX } from "../../state/global-chat/bot-chats";
import { Button } from "../ui/button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../ui/dialog";
import { Input } from "../ui/input";
import { Label } from "../ui/label";

function RenameChatForm({
	conversation,
	botName,
	onDone,
}: Readonly<{
	conversation: RenamedChat;
	botName: string;
	onDone: () => void;
}>) {
	const { t } = useTranslation("bots");
	const nameId = useId();
	const rename = useRenameConversation();
	const [title, setTitle] = useState(conversation.title ?? "");
	const [error, setError] = useState<string | null>(null);
	const trimmed = title.trim();
	const changed = trimmed !== (conversation.title?.trim() ?? "");

	const save = async () => {
		setError(null);
		try {
			await rename.mutateAsync({
				conversationId: conversation.id,
				title: trimmed,
			});
			onDone();
		} catch (cause) {
			setError(
				apiErrorMessage(
					cause,
					t("chats.rename.failed", "Couldn't rename the chat. Try again."),
				),
			);
		}
	};

	return (
		<form
			className="flex flex-col gap-4"
			onSubmit={(event) => {
				event.preventDefault();
				if (changed && trimmed) void save();
			}}
		>
			<div className="flex flex-col gap-1.5">
				<Label htmlFor={nameId}>{t("chats.rename.label", "Name")}</Label>
				<Input
					id={nameId}
					value={title}
					maxLength={CHAT_TITLE_MAX}
					autoFocus
					onChange={(event) => setTitle(event.target.value)}
					placeholder={botName}
				/>
			</div>
			{error && (
				<p role="alert" className="text-sm text-destructive">
					{error}
				</p>
			)}
			<DialogFooter>
				<Button type="button" variant="outline" onClick={onDone}>
					{t("crew.cancel", "Cancel")}
				</Button>
				<Button
					type="submit"
					disabled={!changed || !trimmed || rename.isPending}
				>
					{t("chats.rename.save", "Save")}
				</Button>
			</DialogFooter>
		</form>
	);
}

/** Renames a 1:1 chat with your own bot; without a name it shows the bot's name. */
export function RenameChatDialog({
	open,
	onOpenChange,
	conversation,
	botName,
}: Readonly<{
	open: boolean;
	onOpenChange: (open: boolean) => void;
	conversation: RenamedChat;
	/** What the chat is called while it has no name, shown as the placeholder. */
	botName: string;
}>) {
	const { t } = useTranslation("bots");
	return (
		<Dialog open={open} onOpenChange={onOpenChange}>
			<DialogContent className="sm:max-w-md">
				<DialogHeader>
					<DialogTitle>{t("chats.rename.title", "Rename chat")}</DialogTitle>
					<DialogDescription>
						{t(
							"chats.rename.description",
							"A name helps you find this chat again. Without one, it shows your bot's name.",
						)}
					</DialogDescription>
				</DialogHeader>
				{open && (
					<RenameChatForm
						conversation={conversation}
						botName={botName}
						onDone={() => onOpenChange(false)}
					/>
				)}
			</DialogContent>
		</Dialog>
	);
}
