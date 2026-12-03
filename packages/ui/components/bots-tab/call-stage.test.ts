import { describe, expect, test } from "bun:test";
import { callTurn, captionWindow } from "./call-stage";

describe("callTurn", () => {
	const calm = {
		micBlocked: false,
		botSpeaking: false,
		muted: false,
		botWorking: false,
		listening: true,
		heard: false,
		drafting: false,
	};

	test("follows the turn from listening to the bot's reply", () => {
		expect(callTurn(calm)).toBe("listening");
		expect(callTurn({ ...calm, heard: true })).toBe("hearing");
		expect(callTurn({ ...calm, botWorking: true })).toBe("thinking");
		expect(callTurn({ ...calm, botWorking: true, heard: true })).toBe(
			"thinking",
		);
		expect(callTurn({ ...calm, botWorking: true, botSpeaking: true })).toBe(
			"speaking",
		);
	});

	test("saying more while the bot works shows your words again", () => {
		expect(callTurn({ ...calm, botWorking: true, drafting: true })).toBe(
			"hearing",
		);
	});

	test("a silent microphone outranks everything, and a bot that cannot listen is named", () => {
		expect(callTurn({ ...calm, micBlocked: true, botSpeaking: true })).toBe(
			"blocked",
		);
		expect(callTurn({ ...calm, muted: true, heard: true })).toBe("muted");
		expect(callTurn({ ...calm, listening: false, drafting: true })).toBe(
			"deaf",
		);
	});
});

describe("captionWindow", () => {
	const text =
		"Three things are open: the pricing page copy, the iOS review, and the changelog.";

	test("splits at a word, never inside one", () => {
		const { said, rest } = captionWindow(text, 0.5);
		expect(said + rest).toBe(text.slice(text.indexOf(said)));
		expect(said.endsWith(" ")).toBe(true);
		expect(text.startsWith(said)).toBe(true);
	});

	test("shows the opening when the position is unknown and everything once it is done", () => {
		expect(captionWindow(text, null, 20)).toEqual({
			said: text.slice(0, 20),
			rest: "",
		});
		expect(captionWindow(text, 1)).toEqual({ said: text, rest: "" });
		expect(captionWindow(text, 0)).toEqual({ said: "", rest: text });
	});

	test("moves along a long text and keeps to the span", () => {
		const long = Array.from({ length: 80 }, (_, i) => `word${i}`).join(" ");
		const { said, rest } = captionWindow(long, 0.6, 60);
		expect((said + rest).length).toBeLessThanOrEqual(60);
		expect(long.includes(said + rest)).toBe(true);
		expect(said.startsWith("word")).toBe(true);
	});
});
