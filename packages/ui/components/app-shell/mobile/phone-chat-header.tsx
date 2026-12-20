"use client";

import type { ReactNode } from "react";
import { emitGuideEvent } from "../../../lib/guide/guide-events";
import type { BotPanelControl } from "../../bots-tab/bot-chat-frame";
import { DEFAULT_BOT_PANEL_TAB } from "../../bots-tab/bot-panel-tabs";
import { BotPill } from "../../bots-tab/bot-pill";
import type { DraftRelay } from "../../global-chat/chat-bot-avatar";
import type { GlobalChatBotView } from "../../global-chat/use-global-chat-bot";
import { useMobileHeader } from "../../ui/mobile-header";

export interface PhoneChatHeaderProps {
	view: GlobalChatBotView;
	relay: DraftRelay;
	panel: BotPanelControl;
	/** The chat's buttons, such as the call and the options menu. */
	actions: ReactNode;
}

/**
 * Puts a bot chat into the phone header: the bot as a pill that opens its details and settings,
 * and the chat's buttons in the header's capsule. The model is picked from the composer's "+".
 */
export function PhoneChatHeader({
	view,
	relay,
	panel,
	actions,
}: Readonly<PhoneChatHeaderProps>) {
	const open = panel.tab !== null;
	const { onTabChange } = panel;
	useMobileHeader(
		{
			title: (
				<BotPill
					view={view}
					relay={relay}
					expanded={open}
					onToggle={() => {
						if (!open) emitGuideEvent("bots:details-opened");
						onTabChange(open ? null : DEFAULT_BOT_PANEL_TAB);
					}}
				/>
			),
			right: actions,
		},
		[view, relay, open, onTabChange, actions],
	);
	return null;
}
