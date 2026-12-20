"use client";

import { useState } from "react";
import { seedGradient } from "../../lib/seed-gradient";
import { userInitials } from "../../lib/user-display";
import { cn } from "../../lib/utils";
import { IdentityAvatar } from "../identity/identity-avatar";
import { ShellBotFace } from "./shell-bot-face";
import type { ShellChatFace as Face } from "./shell-chats-model";

/** A group's picture, or its initials over the group's gradient while it has none. */
function RoomFace({
	roomId,
	title,
	imageUrl,
	size,
}: Readonly<{
	roomId: string;
	title: string;
	imageUrl: string | null;
	size: number;
}>) {
	const [failedUrl, setFailedUrl] = useState<string | null>(null);
	const picture = imageUrl && imageUrl !== failedUrl ? imageUrl : null;
	const style = { width: size, height: size };
	if (picture)
		return (
			<img
				src={picture}
				alt=""
				aria-hidden
				draggable={false}
				onError={() => setFailedUrl(picture)}
				className="shrink-0 rounded-md object-cover"
				style={style}
			/>
		);
	return (
		<span
			aria-hidden
			className={cn(
				"flex shrink-0 items-center justify-center rounded-md font-semibold text-white",
				size < 28 ? "text-[8px]" : "text-xs",
			)}
			style={{ ...style, backgroundImage: seedGradient(roomId) }}
		>
			{userInitials(title)}
		</span>
	);
}

/** A chat row's face: the own bot's look, the person or bot on the other side, or the group's picture. */
export function ShellChatFace({
	face,
	title,
	size = 20,
}: Readonly<{ face: Face; title: string; size?: number }>) {
	switch (face.type) {
		case "bot":
			return (
				<span
					className="flex shrink-0 items-center justify-center overflow-hidden rounded-full bg-muted"
					style={{ width: size, height: size }}
				>
					<ShellBotFace appearance={face.appearance} size={size} />
				</span>
			);
		case "identity":
			return (
				<IdentityAvatar
					subject={face.subject}
					size={size}
					className="shrink-0"
				/>
			);
		case "room":
			return (
				<RoomFace
					roomId={face.roomId}
					title={title}
					imageUrl={face.imageUrl}
					size={size}
				/>
			);
	}
}
