import { describe, expect, test } from "bun:test";
import type { IBot } from "../../state/backend-state/bot-state";
import type { IConversationMember } from "../../state/backend-state/inbox-state";
import {
	botsWithoutOwnerMemory,
	dismissalKey,
} from "./owner-memory-hint-model";

const member = (
	principal_id: string,
	extra: Partial<IConversationMember> = {},
): IConversationMember => ({
	principal_id,
	kind: principal_id.startsWith("bot_") ? "bot" : "user",
	added_by: null,
	joined_at: "2026-12-01T00:00:00Z",
	...extra,
});

const room = (members: IConversationMember[], extra = {}) => ({
	id: "room_q1",
	kind: "group" as const,
	encryption: "plain" as const,
	local: false,
	members,
	...extra,
});

const ownBots: Pick<IBot, "id" | "capabilities">[] = [
	{ id: "bot_scout", capabilities: ["memory"] },
	{ id: "bot_helper", capabilities: [] },
];

const said = (...senders: string[]) =>
	senders.map((sender_id) => ({ sender_id, kind: "message" as const }));

const none = new Set<string>();

describe("botsWithoutOwnerMemory", () => {
	test("names an own remembering bot that answered with 1:1 memory off", () => {
		const conversation = room([
			member("user-sam"),
			member("bot_scout"),
			member("bot_penny"),
		]);
		expect(
			botsWithoutOwnerMemory(
				conversation,
				ownBots,
				said("user-sam", "bot_scout", "bot_penny"),
				none,
			),
		).toEqual(["bot_scout"]);
	});

	test("stays quiet before the bot says anything", () => {
		const conversation = room([member("user-sam"), member("bot_scout")]);
		expect(
			botsWithoutOwnerMemory(conversation, ownBots, said("user-sam"), none),
		).toEqual([]);
	});

	test("skips a bot whose 1:1 memory is on here", () => {
		const conversation = room([
			member("bot_scout", { limits: { use_owner_memory: true } }),
		]);
		expect(
			botsWithoutOwnerMemory(conversation, ownBots, said("bot_scout"), none),
		).toEqual([]);
	});

	test("skips a bot without memory", () => {
		const conversation = room([member("bot_helper")]);
		expect(
			botsWithoutOwnerMemory(conversation, ownBots, said("bot_helper"), none),
		).toEqual([]);
	});

	test("skips a bot whose only entries are not messages", () => {
		const conversation = room([member("bot_scout")]);
		expect(
			botsWithoutOwnerMemory(
				conversation,
				ownBots,
				[{ sender_id: "bot_scout", kind: "reaction" }],
				none,
			),
		).toEqual([]);
	});

	test("respects a dismissal for this room only", () => {
		const conversation = room([member("bot_scout")]);
		const dismissed = new Set([dismissalKey("room_q1", "bot_scout")]);
		expect(
			botsWithoutOwnerMemory(
				conversation,
				ownBots,
				said("bot_scout"),
				dismissed,
			),
		).toEqual([]);
		expect(
			botsWithoutOwnerMemory(
				{ ...conversation, id: "room_q2" },
				ownBots,
				said("bot_scout"),
				dismissed,
			),
		).toEqual(["bot_scout"]);
	});

	test("never asks in direct, encrypted or local rooms", () => {
		const members = [member("bot_scout")];
		for (const extra of [
			{ kind: "direct" as const },
			{ encryption: "e2e" as const },
			{ local: true },
		]) {
			expect(
				botsWithoutOwnerMemory(
					room(members, extra),
					ownBots,
					said("bot_scout"),
					none,
				),
			).toEqual([]);
		}
	});
});
