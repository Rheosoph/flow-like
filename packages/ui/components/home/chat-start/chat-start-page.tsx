"use client";

import { useTranslation } from "@flow-like/locales";
import { type ReactNode, useCallback, useRef } from "react";
import { useIsMobile } from "../../../hooks/use-mobile";
import type { ChatBoxRef } from "../../interfaces/chat-default/chatbox";
import { BotSwitcher } from "./bot-switcher";
import { NewAppPill } from "./new-app-pill";
import { PhoneLaunchpad } from "./phone-launchpad";
import { StartAppCards } from "./start-app-cards";
import { StartComposer } from "./start-composer";
import { StartGreeting } from "./start-greeting";
import { useStartBots } from "./use-start-bots";

export interface ChatStartPageProps {
	/** `?bot=`: the bot the page opens with. */
	botParam: string | null;
	/** The Chat / Dashboard switch, top right; a phone has tabs at the bottom instead. */
	modeSwitch?: ReactNode;
}

/**
 * Home in chat mode: pick a bot, ask it anything, or open one of your apps. Phones get the
 * launchpad. Picking a bot puts the cursor in the composer.
 */
export function ChatStartPage({
	botParam,
	modeSwitch,
}: Readonly<ChatStartPageProps>) {
	const { t } = useTranslation("chat");
	const { bots, selected, select } = useStartBots(botParam);
	const phone = useIsMobile();
	const composer = useRef<ChatBoxRef>(null);
	const focusComposer = useCallback(() => composer.current?.focusInput?.(), []);
	if (phone) {
		return (
			<PhoneLaunchpad
				bots={bots}
				selected={selected}
				onSelect={select}
				composerRef={composer}
				onBotPicked={focusComposer}
			/>
		);
	}
	return (
		<main
			data-home-mode="chat"
			className="flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto"
		>
			<header className="flex shrink-0 flex-wrap items-center justify-between gap-3 px-4 py-3 sm:px-5">
				<BotSwitcher
					bots={bots}
					selected={selected}
					onSelect={select}
					onBotPicked={focusComposer}
				/>
				{modeSwitch}
			</header>
			<div className="flex flex-[1_0_auto] flex-col items-center justify-center gap-5 px-4 pb-8 pt-2 sm:px-6">
				<NewAppPill />
				<StartGreeting />
				<div className="w-full max-w-[760px]">
					<StartComposer bot={selected} composerRef={composer} />
				</div>
				<div className="w-full max-w-[760px] pt-3.5">
					<StartAppCards />
				</div>
			</div>
			{selected && (
				<p className="shrink-0 px-4 pb-3.5 text-center text-xs text-muted-foreground">
					{t(
						"start.disclaimer",
						"{{name}} can make mistakes. Check important answers.",
						{
							name: selected.member.name,
						},
					)}
				</p>
			)}
		</main>
	);
}
