import type {
	IBotState,
	IBotTurnWarmOptions,
} from "../backend-state/bot-state";
import { activeBotTarget } from "./bot-inbox";
import { botConversationId } from "./global-chat-bots";
import { useGlobalChatStore } from "./global-chat-store";

export const WARM_WINDOW_MS = 60_000;
const MAX_TRACKED = 64;

const last = new Map<string, number>();

/** Whether this conversation may be warmed now; claims the window when it may. */
export function claimWarmWindow(
	botId: string,
	conversationId: string,
	now = Date.now(),
): boolean {
	for (const [key, at] of last)
		if (now - at >= WARM_WINDOW_MS) last.delete(key);
	const key = `${botId}\n${conversationId}`;
	if (last.has(key)) return false;
	if (last.size >= MAX_TRACKED) last.delete(last.keys().next().value as string);
	last.set(key, now);
	return true;
}

export function resetWarmWindows() {
	last.clear();
}

/** Warms the bot's next turn, at most once per conversation per window; never throws. */
export function warmBotTurn(
	bots: Pick<IBotState, "warmTurn"> | undefined,
	botId: string,
	conversationId: string,
	options?: IBotTurnWarmOptions,
): void {
	if (!bots?.warmTurn || !claimWarmWindow(botId, conversationId)) return;
	bots.warmTurn(botId, conversationId, options).catch(() => undefined);
}

/** The warm-up of the open bot chat's next turn, on its first keystroke. */
export function warmActiveBotChat(
	bots: Pick<IBotState, "warmTurn"> | undefined,
	chatId: string,
	liveCall = false,
): void {
	if (!bots?.warmTurn) return;
	const target = activeBotTarget(chatId);
	if (!target) return;
	warmTarget(bots, target, liveCall);
}

/** The warm-up of a bot's next spoken turn, on the first partial transcript of an utterance. */
export function warmBotCall(
	bots: Pick<IBotState, "warmTurn"> | undefined,
	botId: string,
): void {
	if (!bots?.warmTurn) return;
	const target = activeBotTarget(botConversationId(botId));
	if (target) warmTarget(bots, target, true);
}

function warmTarget(
	bots: Pick<IBotState, "warmTurn">,
	target: { botId: string; conversationId: string },
	liveCall: boolean,
): void {
	const { selectedModelId, embeddingModelId } = useGlobalChatStore.getState();
	warmBotTurn(bots, target.botId, target.conversationId, {
		modelId: selectedModelId || undefined,
		embeddingModelId: embeddingModelId || undefined,
		liveCall,
	});
}
