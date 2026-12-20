"use client";

import { cn } from "../../lib/utils";
import { BotAvatar } from "../bots/bot-avatar";
import type { BotAppearance } from "../bots/types";

/** A bot's still face for sidebar rows; lists hold many, so it never animates. */
export function ShellBotFace({
	appearance,
	size = 20,
	className,
}: Readonly<{
	appearance?: Partial<BotAppearance>;
	size?: number;
	className?: string;
}>) {
	return (
		<BotAvatar
			appearance={appearance}
			size={size}
			animated={false}
			decorative
			className={cn("shrink-0 [&_.fl-bot-badges]:hidden", className)}
		/>
	);
}
