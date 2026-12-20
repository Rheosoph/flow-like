"use client";

import { useTranslation } from "@flow-like/locales";
import { Users } from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { create } from "zustand";
import type {
	IOrgView,
	ITeamInvitation,
} from "../../state/backend-state/bot-team-state";
import {
	chatPageRoute,
	chatPageTargetOf,
} from "../../state/global-chat/bot-chats";
import { conversationBotId } from "../../state/global-chat/global-chat-bots";
import { InvitationNeed } from "../bots-tab/needs-you-section";
import { TeamInvitationCards } from "../bots-tab/team-invitation-cards";
import type { CrewDirectory } from "../bots-tab/use-crew-directory";
import { IdentityAvatar } from "../identity/identity-avatar";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "../ui/dialog";
import { ShellChatFace } from "./chat-face";
import type { ShellChatNeed } from "./shell-chats-model";
import { useShellBots } from "./use-shell-bots";
import type { ShellWaiting } from "./use-shell-chats";

const FACE_SIZE = 20;

/** The waiting item whose card is open, so the rail's flyout and the list open the same dialog. */
export const useWaitingDialog = create<{
	key: string | null;
	show: (key: string) => void;
	close: () => void;
}>((set) => ({
	key: null,
	show: (key) => set({ key }),
	close: () => set({ key: null }),
}));

/** The short word a row shows for what waits in it. */
export function NeedTag({ children }: Readonly<{ children: ReactNode }>) {
	return (
		<span className="shrink-0 text-[11px] font-medium text-primary">
			{children}
		</span>
	);
}

export function useNeedLabel(): (need: ShellChatNeed) => string {
	const { t } = useTranslation("nav");
	return (need) =>
		need === "approval"
			? t("shell.needs.approval", "Approval")
			: t("shell.needs.question", "Question");
}

export interface WaitingView {
	face: ReactNode;
	title: string;
	tag: string;
	/** Where the item opens; without one it opens its card in the waiting dialog. */
	href?: string;
}

/** How a waiting item shows as a row: who asks, about what, and the word for it. */
export function useWaitingView(
	item: ShellWaiting,
	directory: CrewDirectory,
): WaitingView {
	const { t } = useTranslation("nav");
	const { describe } = useShellBots();
	const request = t("shell.needs.request", "Request");
	const invitation = t("shell.needs.invitation", "Invitation");
	switch (item.type) {
		case "question": {
			const bot = describe(conversationBotId(item.session));
			return {
				face: (
					<ShellChatFace
						face={{ type: "bot", appearance: bot.appearance }}
						title={bot.name}
						size={FACE_SIZE}
					/>
				),
				title: bot.name,
				tag: t("shell.needs.question", "Question"),
				href: chatPageRoute(chatPageTargetOf(item.session), item.session),
			};
		}
		case "invitation": {
			const { invitation: invite } = item;
			const isRequest = invite.conversation_kind === "direct";
			const inviter = invite.invited_by ?? "";
			return {
				face: inviter ? (
					<IdentityAvatar
						subject={inviter}
						size={FACE_SIZE}
						className="shrink-0"
					/>
				) : (
					<ShellChatFace
						face={{
							type: "room",
							roomId: invite.conversation_id,
							imageUrl: null,
						}}
						title={invite.title ?? ""}
						size={FACE_SIZE}
					/>
				),
				title: isRequest
					? directory(inviter).name
					: invite.title?.trim() ||
						t("shell.needs.untitledGroup", "Group chat"),
				tag: isRequest ? request : invitation,
			};
		}
		case "team": {
			const { invitation: invite } = item;
			const asks = invite.kind === "chat_request";
			const askerId =
				(asks || invite.kind === "app_pin"
					? invite.user_id
					: invite.invited_by) ?? "";
			return {
				face: askerId ? (
					<IdentityAvatar
						subject={askerId}
						size={FACE_SIZE}
						className="shrink-0"
					/>
				) : (
					<span className="flex size-5 shrink-0 items-center justify-center rounded-md bg-muted text-muted-foreground">
						<Users aria-hidden className="size-3!" />
					</span>
				),
				title: asks ? directory(askerId).name : invite.team_name,
				tag: asks ? request : invitation,
			};
		}
	}
}

/** A waiting item's face, title and word, laid out like a chat row. */
export function WaitingContent({ view }: Readonly<{ view: WaitingView }>) {
	return (
		<>
			{view.face}
			<span className="min-w-0 flex-1 truncate font-medium">{view.title}</span>
			<NeedTag>{view.tag}</NeedTag>
		</>
	);
}

/**
 * The card of the invitation or request picked in the list or the rail, with its answers. It
 * closes once the item is answered and leaves the list.
 */
export function WaitingDialog({
	waiting,
	org,
	directory,
	onDismissTeam,
}: Readonly<{
	waiting: readonly ShellWaiting[];
	org: IOrgView;
	directory: CrewDirectory;
	onDismissTeam: (invitation: ITeamInvitation) => void;
}>) {
	const { t } = useTranslation("nav");
	const key = useWaitingDialog((state) => state.key);
	const close = useWaitingDialog((state) => state.close);
	const item =
		waiting.find((entry) => entry.key === key && entry.type !== "question") ??
		null;
	const [shown, setShown] = useState<ShellWaiting | null>(item);
	if (item && item !== shown) setShown(item);
	const gone = key !== null && item === null;
	useEffect(() => {
		if (gone) close();
	}, [close, gone]);
	return (
		<Dialog
			open={item !== null}
			onOpenChange={(open) => {
				if (!open) close();
			}}
		>
			<DialogContent className="sm:max-w-md" aria-describedby={undefined}>
				<DialogHeader>
					<DialogTitle>{t("shell.needs.title", "Waiting for you")}</DialogTitle>
				</DialogHeader>
				{shown?.type === "invitation" && (
					<InvitationNeed invitation={shown.invitation} directory={directory} />
				)}
				{shown?.type === "team" && (
					<TeamInvitationCards
						invitations={[shown.invitation]}
						org={org}
						directory={directory}
						onDismiss={onDismissTeam}
					/>
				)}
			</DialogContent>
		</Dialog>
	);
}
