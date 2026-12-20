"use client";

import { FocusedChatView } from "@flow-like/flow-like-ui/components/global-chat/focused-chat-view";
import { useSearchParams } from "next/navigation";
import { Suspense } from "react";

export default function ChatPage() {
	return (
		<Suspense fallback={null}>
			<ChatPageContent />
		</Suspense>
	);
}

/**
 * `/chat?conversation=` shows one chat, `/chat?bot=` that bot's main chat; without either it is the
 * Assistant's. `?panel=` opens the bot's panel on that tab.
 */
function ChatPageContent() {
	const params = useSearchParams();
	const conversationId = params.get("conversation")?.trim() || null;
	const botId = params.get("bot")?.trim() || null;

	return (
		<main className="flex flex-col flex-1 w-full min-h-0 overflow-hidden bg-background">
			<FocusedChatView conversationId={conversationId} botId={botId} />
		</main>
	);
}
