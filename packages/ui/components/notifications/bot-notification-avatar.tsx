"use client";

import { useBot } from "../../hooks/use-bots";
import { BotAvatar } from "../bots/bot-avatar";

const BOT_CHAT_LINKS = ["/chat?bot=", "/bots?bot="] as const;

/** The bot a notification came from: its chat is the link, so the link names it. */
export function notificationBotId(link?: string | null): string | null {
	const prefix = BOT_CHAT_LINKS.find((item) => link?.startsWith(item));
	if (!link || !prefix) return null;
	const id = link.slice(prefix.length).split(/[&#]/)[0];
	return id ? id : null;
}

/** The bot's own avatar in place of an app icon. */
export function BotNotificationAvatar({
	botId,
	className,
}: Readonly<{ botId: string; className?: string }>) {
	const { data: bot } = useBot(botId);
	return (
		<BotAvatar
			appearance={bot?.appearance}
			size={24}
			animated={false}
			decorative
			className={className}
		/>
	);
}
