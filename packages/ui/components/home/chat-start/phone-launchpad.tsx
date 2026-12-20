"use client";

import type { RefObject } from "react";
import { PhonePicker } from "../../app-shell/mobile/phone-picker";
import type { ChatBoxRef } from "../../interfaces/chat-default/chatbox";
import { useMobileHeader } from "../../ui/mobile-header";
import { LaunchpadAppChips } from "./app-chips";
import { GuideLine } from "./next-ladder";
import { StartComposer } from "./start-composer";
import { PhoneGreeting } from "./start-greeting";
import type { StartBot } from "./use-start-bots";

export interface PhoneLaunchpadProps {
	bots: readonly StartBot[];
	selected?: StartBot;
	onSelect: (key: string) => void;
	composerRef: RefObject<ChatBoxRef | null>;
	/** Runs inside the tap that picked a bot, so focusing the composer raises the keyboard. */
	onBotPicked: () => void;
}

function LaunchpadHeader({
	bots,
	selected,
	onSelect,
	onBotPicked,
}: Readonly<Omit<PhoneLaunchpadProps, "composerRef">>) {
	useMobileHeader(
		{
			title: (
				<PhonePicker
					bots={bots}
					selected={selected}
					onPickBot={(bot) => onSelect(bot.member.key)}
					onBotPicked={onBotPicked}
				/>
			),
		},
		[bots, selected, onSelect, onBotPicked],
	);
	return null;
}

/**
 * Home's Chat tab on a phone: the guide's line under the header, the greeting in the middle, three
 * apps to jump into, and the composer at the thumb. The header carries the bot and model picker.
 */
export function PhoneLaunchpad({
	bots,
	selected,
	onSelect,
	composerRef,
	onBotPicked,
}: Readonly<PhoneLaunchpadProps>) {
	return (
		<main
			data-home-mode="chat"
			className="flex min-h-0 min-w-0 flex-1 flex-col"
		>
			<LaunchpadHeader
				bots={bots}
				selected={selected}
				onSelect={onSelect}
				onBotPicked={onBotPicked}
			/>
			<div className="flex min-h-0 flex-1 flex-col overflow-y-auto overscroll-contain">
				<GuideLine className="mt-0.5 shrink-0" />
				<div className="flex min-h-28 flex-1 items-center justify-center px-8 py-4">
					<PhoneGreeting />
				</div>
			</div>
			<LaunchpadAppChips className="shrink-0" />
			<div className="shrink-0 px-2.5 pb-1.5">
				<StartComposer bot={selected} phone composerRef={composerRef} />
			</div>
		</main>
	);
}
