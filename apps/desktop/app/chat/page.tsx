"use client";

import { FocusedChatView } from "@flow-like/flow-like-ui/components/global-chat/focused-chat-view";
import { getApiOrigin } from "@flow-like/flow-like-ui/lib/api-url";
import { useBackend } from "@flow-like/flow-like-ui/state/backend-state";
import { useSearchParams } from "next/navigation";
import { Suspense } from "react";
import { useAuth } from "react-oidc-context";
import { NativeVoiceInput } from "../../components/native-voice-input";

export default function ChatPage() {
	return (
		<Suspense fallback={null}>
			<ChatPageContent />
		</Suspense>
	);
}

/** Drops only `?voice=`, so the chat stays open. */
function closeVoiceInput() {
	const params = new URLSearchParams(window.location.search);
	params.delete("voice");
	const query = params.toString();
	const { pathname } = window.location;
	window.history.replaceState(
		null,
		"",
		query ? `${pathname}?${query}` : pathname,
	);
}

/**
 * `/chat?conversation=` shows one chat, `/chat?bot=` that bot's main chat; without either it is the
 * Assistant's. `?panel=` opens the bot's panel on that tab.
 */
function ChatPageContent() {
	const params = useSearchParams();
	const backend = useBackend();
	const auth = useAuth();
	const conversationId = params.get("conversation")?.trim() || null;
	const botId = params.get("bot")?.trim() || null;

	const scope = JSON.stringify([
		getApiOrigin(backend.profile),
		backend.profile?.id ?? "",
		(auth.isAuthenticated ? auth.user?.profile.sub : undefined) ?? "local",
	]);
	return (
		<main className="flex flex-col flex-1 w-full min-h-0 overflow-hidden bg-background">
			{params.get("voice") === "1" && (
				<NativeVoiceInput key={scope} scope={scope} onClose={closeVoiceInput} />
			)}
			<FocusedChatView conversationId={conversationId} botId={botId} />
		</main>
	);
}
