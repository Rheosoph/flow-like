"use client";

import { useMemo } from "react";
import { useOrg } from "../../hooks/use-bot-teams";
import { useBots } from "../../hooks/use-bots";
import { useConversations, useInvitations } from "../../hooks/use-inbox";
import type { IBot } from "../../state/backend-state/bot-state";
import type {
	IOrgView,
	ITeamInvitation,
} from "../../state/backend-state/bot-team-state";
import type {
	IConversation,
	IInvitation,
} from "../../state/backend-state/inbox-state";
import { botChatsOf, ownChatBots } from "../../state/global-chat/bot-chats";
import { useGlobalChatStore } from "../../state/global-chat/global-chat-store";
import {
	NO_CONVERSATIONS,
	selectPromptChat,
	useBotIds,
	useCrewAccount,
} from "../bots-tab/crew-data";
import type { CrewMode } from "../bots-tab/crew-model";
import {
	teamInvitationKey,
	useTeamInvitations,
} from "../bots-tab/team-invitation-cards";
import { useHiddenBots } from "../bots-tab/use-bot-visibility";
import {
	type ConversationText,
	useConversationText,
} from "../bots-tab/use-conversation-text";
import {
	type CrewDirectory,
	useCrewDirectory,
} from "../bots-tab/use-crew-directory";
import {
	type IShellChat,
	buildShellChats,
	sessionConversationId,
	shellChatPrincipalIds,
} from "./shell-chats-model";
import { useShellBots } from "./use-shell-bots";

/**
 * Something that waits on the reader outside any listed chat: a room invitation or message
 * request, a team invitation, or a question from a chat the list doesn't hold, such as Flux's.
 */
export type ShellWaiting =
	| { type: "invitation"; key: string; invitation: IInvitation }
	| { type: "team"; key: string; invitation: ITeamInvitation }
	| { type: "question"; key: string; session: string };

export interface ShellChats {
	me: string | null;
	mode: CrewMode;
	bots: readonly IBot[] | undefined;
	conversations: readonly IConversation[];
	chats: readonly IShellChat[];
	waiting: readonly ShellWaiting[];
	org: IOrgView;
	dismissTeamInvitation: (invitation: ITeamInvitation) => void;
	directory: CrewDirectory;
	text: ConversationText;
	isLoading: boolean;
}

const NO_INVITATIONS: readonly IInvitation[] = [];
const NO_TEAM_INVITATIONS: readonly ITeamInvitation[] = [];

/**
 * Every conversation of the reader for the sidebar, and what waits on them besides: room
 * invitations, message requests, team invitations and a question no listed chat holds. A guest
 * has none.
 */
export function useShellChats(): ShellChats {
	const { me, mode } = useCrewAccount();
	const guest = mode === "guest";
	const botsQuery = useBots();
	const conversationsQuery = useConversations();
	const invitationsQuery = useInvitations();
	const hiddenBots = useHiddenBots().keys;
	const { org } = useOrg();
	const team = useTeamInvitations(org);
	const promptSession = useGlobalChatStore(selectPromptChat);
	const { describe } = useShellBots();
	const bots = guest ? undefined : botsQuery.data;
	const conversations = guest
		? NO_CONVERSATIONS
		: (conversationsQuery.data ?? NO_CONVERSATIONS);
	const invitations = guest
		? NO_INVITATIONS
		: (invitationsQuery.data ?? NO_INVITATIONS);
	const teamInvitations = guest ? NO_TEAM_INVITATIONS : team.items;
	const botIds = useBotIds(bots);
	const ownBots = useMemo(() => ownChatBots(bots, me), [bots, me]);

	const principalIds = useMemo(
		() =>
			shellChatPrincipalIds(conversations, me, invitations, teamInvitations),
		[conversations, me, invitations, teamInvitations],
	);
	const directory = useCrewDirectory(principalIds, { me, bots });
	const text = useConversationText(directory, me);

	const questionId = useMemo(
		() =>
			sessionConversationId(promptSession, botChatsOf(conversations, ownBots)),
		[conversations, ownBots, promptSession],
	);
	const chats = useMemo(
		() =>
			buildShellChats({
				conversations,
				me,
				ownBots,
				botIds,
				hiddenBots,
				questionId,
				title: text.title,
				name: (id) => directory(id).name,
				bot: (id) => describe(id),
			}),
		[
			botIds,
			conversations,
			describe,
			directory,
			hiddenBots,
			me,
			ownBots,
			questionId,
			text.title,
		],
	);
	const waiting = useMemo<ShellWaiting[]>(() => {
		const asked =
			promptSession &&
			!(questionId && chats.some((chat) => chat.id === questionId))
				? [
						{
							type: "question" as const,
							key: `question:${promptSession}`,
							session: promptSession,
						},
					]
				: [];
		return [
			...asked,
			...invitations.map((invitation) => ({
				type: "invitation" as const,
				key: `invitation:${invitation.id}`,
				invitation,
			})),
			...teamInvitations.map((invitation) => ({
				type: "team" as const,
				key: `team:${teamInvitationKey(invitation)}`,
				invitation,
			})),
		];
	}, [chats, invitations, promptSession, questionId, teamInvitations]);

	return {
		me,
		mode,
		bots,
		conversations,
		chats,
		waiting,
		org,
		dismissTeamInvitation: team.dismiss,
		directory,
		text,
		isLoading: !guest && (botsQuery.isLoading || conversationsQuery.isLoading),
	};
}
