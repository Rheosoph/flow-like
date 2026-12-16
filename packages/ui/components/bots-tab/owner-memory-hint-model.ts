import {
	FLOWPILOT_CAPABILITY,
	type IBot,
	MEMORY_CAPABILITY,
} from "../../state/backend-state/bot-state";
import type {
	IConversation,
	IInboxEntry,
} from "../../state/backend-state/inbox-state";

const DISMISSED_KEY = "bots.ownerMemoryHint.dismissed";

/**
 * The viewer's own bots that answered in this group without recalling the viewer's 1:1 chat:
 * they remember, the group's limits leave "Use 1:1 memory" off, and they have posted here.
 * Encrypted and local rooms keep no bot memory, so they never ask.
 */
export function botsWithoutOwnerMemory(
	conversation: Pick<
		IConversation,
		"id" | "kind" | "encryption" | "local" | "members"
	>,
	ownBots: readonly Pick<IBot, "id" | "capabilities">[],
	entries: readonly Pick<IInboxEntry, "sender_id" | "kind">[],
	dismissed: ReadonlySet<string>,
): string[] {
	if (
		conversation.kind !== "group" ||
		conversation.encryption === "e2e" ||
		conversation.local
	) {
		return [];
	}
	const remembering = new Set(
		ownBots
			.filter(
				(bot) =>
					bot.capabilities.includes(MEMORY_CAPABILITY) ||
					bot.capabilities.includes(FLOWPILOT_CAPABILITY),
			)
			.map((bot) => bot.id),
	);
	const answered = new Set(
		entries
			.filter((entry) => entry.kind === "message")
			.map((entry) => entry.sender_id),
	);
	return conversation.members
		.filter(
			(member) =>
				member.kind === "bot" &&
				remembering.has(member.principal_id) &&
				answered.has(member.principal_id) &&
				member.limits?.use_owner_memory !== true &&
				!dismissed.has(dismissalKey(conversation.id, member.principal_id)),
		)
		.map((member) => member.principal_id);
}

export function dismissalKey(conversationId: string, botId: string): string {
	return `${conversationId}/${botId}`;
}

export function readDismissed(): Set<string> {
	try {
		const stored: unknown = JSON.parse(
			localStorage.getItem(DISMISSED_KEY) ?? "[]",
		);
		return new Set(
			Array.isArray(stored)
				? stored.filter((key): key is string => typeof key === "string")
				: [],
		);
	} catch {
		return new Set();
	}
}

export function writeDismissed(dismissed: ReadonlySet<string>): void {
	try {
		localStorage.setItem(DISMISSED_KEY, JSON.stringify([...dismissed]));
	} catch {
		// Without browser storage the hint stays dismissed until the next visit.
	}
}
