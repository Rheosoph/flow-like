"use client";

import { useTranslation } from "@flow-like/locales";
import { BrainIcon, XIcon } from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import { useSetMemberLimits } from "../../hooks/use-inbox";
import type { IBot } from "../../state/backend-state/bot-state";
import type {
	IConversation,
	IInboxEntry,
} from "../../state/backend-state/inbox-state";
import { Button } from "../ui/button";
import {
	botsWithoutOwnerMemory,
	dismissalKey,
	readDismissed,
	writeDismissed,
} from "./owner-memory-hint-model";
import { draftFromLimits, limitsFromDraft } from "./room-limits-model";
import type { CrewDirectory } from "./use-crew-directory";

/**
 * Tells the owner, once their bot has answered in a group, that it doesn't use what they told it
 * in their 1:1 chat here, and lets them switch that on or keep it off.
 */
export function OwnerMemoryHint({
	conversation,
	bots,
	entries,
	directory,
}: Readonly<{
	conversation: IConversation;
	bots?: readonly IBot[];
	entries: readonly IInboxEntry[];
	directory: CrewDirectory;
}>) {
	const { t } = useTranslation("bots");
	const setLimits = useSetMemberLimits();
	const [dismissed, setDismissed] = useState(readDismissed);
	const botIds = useMemo(
		() => botsWithoutOwnerMemory(conversation, bots ?? [], entries, dismissed),
		[conversation, bots, entries, dismissed],
	);
	const botId = botIds[0];
	const dismiss = useCallback(() => {
		if (!botId) return;
		const next = new Set(dismissed);
		next.add(dismissalKey(conversation.id, botId));
		writeDismissed(next);
		setDismissed(next);
	}, [botId, conversation.id, dismissed]);
	if (!botId) return null;
	const member = conversation.members.find(
		(candidate) => candidate.principal_id === botId,
	);
	const turnOn = () => {
		const draft = draftFromLimits(member?.limits);
		setLimits.mutate({
			conversationId: conversation.id,
			botId,
			limits: limitsFromDraft(
				{ ...draft, useOwnerMemory: true },
				member?.limits,
			),
		});
	};
	return (
		<div className="flex shrink-0 items-center gap-2 border-b bg-muted/40 px-4.5 py-2 text-[13px]">
			<BrainIcon className="size-3.5 shrink-0 text-primary" aria-hidden />
			<p className="min-w-0 flex-1 leading-snug">
				{t(
					"roomLimits.ownerMemoryHint.text",
					"{{bot}} doesn't use what you told it in your 1:1 chat here.",
					{ bot: directory(botId).name },
				)}
			</p>
			<Button
				type="button"
				size="sm"
				variant="outline"
				className="h-7 shrink-0"
				disabled={setLimits.isPending}
				onClick={turnOn}
			>
				{t("roomLimits.ownerMemoryHint.turnOn", "Use 1:1 memory here")}
			</Button>
			<Button
				type="button"
				size="icon"
				variant="ghost"
				className="size-7 shrink-0 text-muted-foreground"
				onClick={dismiss}
				aria-label={t("roomLimits.ownerMemoryHint.dismiss", "Keep it off")}
				title={t("roomLimits.ownerMemoryHint.dismiss", "Keep it off")}
			>
				<XIcon aria-hidden />
			</Button>
		</div>
	);
}
