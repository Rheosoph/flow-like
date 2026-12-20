"use client";

import { useCallback, useMemo, useState } from "react";
import { useDeveloperMode } from "../../../hooks/use-developer-mode";
import type { IBot } from "../../../state/backend-state/bot-state";
import { FLUX_BOT_ID } from "../../../state/global-chat/global-chat-bots";
import {
	type CrewMember,
	crewVisibilityKey,
	useCrewMembers,
	useShownCrew,
} from "../../bots-tab/crew-grid";
import { chatBotIdForSelection } from "../../bots-tab/dock-selection";
import { useHiddenBots } from "../../bots-tab/use-bot-visibility";
import { useChatBotList } from "../../global-chat/use-global-chat-bot";

export interface StartBot {
	member: CrewMember;
	/** What a new chat with this bot starts with (`general` and `flux` name the built-ins). */
	chatId: string;
	/** The bot's entry in the profile's pinned bots. */
	pinKey: string;
}

export function startBotOf(
	member: CrewMember,
	bots: readonly IBot[] | undefined,
): StartBot {
	const chatId = chatBotIdForSelection(member.selection, bots);
	return {
		member,
		chatId: chatId === null ? FLUX_BOT_ID : (chatId ?? member.key),
		pinKey: crewVisibilityKey(member),
	};
}

/** Whether `wanted` (a `?bot=` value or a picked key) names this bot. */
export function namesStartBot(bot: StartBot, wanted: string): boolean {
	const { member } = bot;
	return (
		member.key === wanted ||
		bot.chatId === wanted ||
		member.bot?.id === wanted ||
		member.system === wanted
	);
}

/** The bot the start page opens with: the one `wanted` names, else the Assistant, else the first. */
export function pickStartBot(
	shown: readonly StartBot[],
	all: readonly StartBot[],
	wanted: string | null,
): StartBot | undefined {
	if (wanted) {
		const named =
			shown.find((bot) => namesStartBot(bot, wanted)) ??
			all.find((bot) => namesStartBot(bot, wanted));
		if (named) return named;
	}
	return shown.find((bot) => bot.member.system === "general") ?? shown[0];
}

/**
 * The bots the start page talks to, as the Bots tab lists them for this profile. Flux shows only
 * with Builder tools on. `botParam` (`?bot=`) picks the first one until the person picks another.
 */
export function useStartBots(botParam: string | null) {
	const bots = useChatBotList().data;
	const { developerMode } = useDeveloperMode();
	const hidden = useHiddenBots().keys;
	const crew = useCrewMembers(bots);
	const shownCrew = useShownCrew(crew, hidden);
	const [picked, setPicked] = useState<{
		param: string | null;
		key: string;
	} | null>(null);

	const { all, shown } = useMemo(() => {
		const allowed = (member: CrewMember) =>
			developerMode || member.system !== "flux";
		return {
			all: crew.filter(allowed).map((member) => startBotOf(member, bots)),
			shown: shownCrew
				.filter(allowed)
				.map((member) => startBotOf(member, bots)),
		};
	}, [crew, shownCrew, bots, developerMode]);

	const wanted = picked?.param === botParam ? picked.key : botParam;
	const selected = useMemo(
		() => pickStartBot(shown, all, wanted),
		[shown, all, wanted],
	);

	const select = useCallback(
		(key: string) => setPicked({ param: botParam, key }),
		[botParam],
	);

	return { bots: shown, selected, select };
}
