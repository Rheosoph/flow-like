import { describe, expect, test } from "bun:test";
import {
	createCopilotStreamParser,
	readBotReaction,
} from "../../components/flowpilot/copilot-stream-parser";

describe("bot reaction frame", () => {
	test("the parser reads a reaction frame and keeps it out of the reply text", () => {
		const parser = createCopilotStreamParser();
		const frame = '<reaction>{"emoji":"👍","target":"msg_1"}</reaction>';
		const events = [...parser.push(frame), ...parser.flush()];
		expect(events.filter((event) => event.type === "text")).toEqual([]);
		const reaction = events.find((event) => event.type === "reaction");
		expect(readBotReaction(reaction?.data)).toEqual({
			emoji: "👍",
			target: "msg_1",
		});
	});

	test("a frame without an emoji or a target is no reaction", () => {
		expect(readBotReaction({ emoji: "👍" })).toBeNull();
		expect(readBotReaction({ target: "msg_1" })).toBeNull();
		expect(readBotReaction("👍")).toBeNull();
		expect(readBotReaction(null)).toBeNull();
	});
});
