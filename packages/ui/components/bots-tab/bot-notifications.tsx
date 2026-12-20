"use client";

import { useTranslation } from "@flow-like/locales";
import { BellIcon, BellOffIcon } from "lucide-react";
import { toast } from "sonner";
import { useUpdateBot } from "../../hooks/use-bots";
import type { IBot } from "../../state/backend-state/bot-state";
import { PanelSwitchRow } from "./bot-panel-rows";

/** Whether the owner switched this bot's notifications off. */
export function botNotificationsMuted(bot: Pick<IBot, "appearance">): boolean {
	return bot.appearance.mute_notifications === true;
}

/** The appearance with notifications muted or on; on leaves no key in the saved JSON. */
export function withNotificationsMuted(
	appearance: IBot["appearance"],
	muted: boolean,
): IBot["appearance"] {
	return { ...appearance, mute_notifications: muted ? true : undefined };
}

/** The card's switch for notifications about what the bot does on its own. */
export function BotNotifications({ bot }: Readonly<{ bot: IBot }>) {
	const { t } = useTranslation("bots");
	const { mutateAsync: updateBot, isPending } = useUpdateBot();
	const muted = botNotificationsMuted(bot);
	const toggle = async (enabled: boolean) => {
		try {
			await updateBot({
				botId: bot.id,
				request: {
					appearance: withNotificationsMuted(bot.appearance, !enabled),
				},
			});
		} catch (cause) {
			console.warn("Saving the bot's notification setting failed", cause);
			toast.error(
				t(
					"panel.notifications.failed",
					"The notification setting could not be saved",
				),
			);
		}
	};
	return (
		<PanelSwitchRow
			icon={muted ? BellOffIcon : BellIcon}
			label={t("panel.notifications.label", "Notifications")}
			hint={
				muted
					? t("panel.notifications.off", "Muted")
					: t(
							"panel.card.notifyHint",
							"What it sends on its own reaches you under its name",
						)
			}
			checked={!muted}
			disabled={isPending}
			onCheckedChange={(enabled) => void toggle(enabled)}
		/>
	);
}
