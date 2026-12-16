import { describe, expect, test } from "bun:test";
import { createCopilotStreamParser } from "../../components/flowpilot/copilot-stream-parser";
import { readCallHoldText } from "../../components/flowpilot/copilot-stream-parser";
import type { IMessage } from "../../components/interfaces/chat-default/chat-db";
import {
	type VoiceRunSnapshot,
	type VoiceTurnSender,
	callHoldOf,
	clearCallHold,
	followVoiceReply,
	noteCallHold,
	registerVoiceTurnSender,
	runVoiceTurn,
	voiceTurnSender,
} from "./voice-turn";

const sender: VoiceTurnSender = async () => null;

describe("voice turn registry", () => {
	test("returns the registered sender and forgets it on unregister", () => {
		const unregister = registerVoiceTurnSender("bot_a", sender);
		expect(voiceTurnSender("bot_a")).toBe(sender);
		expect(voiceTurnSender("bot_b")).toBeNull();
		unregister();
		expect(voiceTurnSender("bot_a")).toBeNull();
	});

	test("a stale unregister does not remove a newer sender", () => {
		const first = registerVoiceTurnSender("bot_a", sender);
		const next: VoiceTurnSender = async () => null;
		const second = registerVoiceTurnSender("bot_a", next);
		first();
		expect(voiceTurnSender("bot_a")).toBe(next);
		second();
		expect(voiceTurnSender("bot_a")).toBeNull();
	});
});

describe("runVoiceTurn", () => {
	const request = {
		messageId: "m1",
		text: "hi",
		transcript: { call: "c", offset_ms: 0, duration_ms: 10, mentions: [] },
	};
	const message = (error?: { kind: string }) =>
		({ id: "r1", error }) as unknown as IMessage;

	test("not taken when the chat cannot take it; nothing is sent", async () => {
		let sent = false;
		const handle = await runVoiceTurn(
			request,
			() => false,
			async () => {
				sent = true;
				return undefined;
			},
		);
		expect(handle).toBeNull();
		expect(sent).toBe(false);
	});

	test("resolves with the run id as soon as it starts and maps the outcome", async () => {
		const finish = Promise.withResolvers<IMessage>();
		const handle = await runVoiceTurn(
			request,
			() => true,
			async (voice) => {
				await Promise.resolve();
				voice.onRun("r1");
				return finish.promise;
			},
		);
		expect(handle?.runId).toBe("r1");
		finish.resolve(message({ kind: "cancelled" }));
		expect(await handle?.done).toBe("cancelled");
	});

	test("an error message is failed, a clean one completed", async () => {
		const run = (result: IMessage) =>
			runVoiceTurn(
				request,
				() => true,
				async (voice) => {
					await Promise.resolve();
					voice.onRun("r1");
					return result;
				},
			);
		expect(await (await run(message({ kind: "provider" })))?.done).toBe(
			"failed",
		);
		expect(await (await run(message()))?.done).toBe("completed");
	});

	test("null when the pipeline ends before a run starts", async () => {
		expect(
			await runVoiceTurn(
				request,
				() => true,
				async () => undefined,
			),
		).toBeNull();
		expect(
			await runVoiceTurn(
				request,
				() => true,
				async () => {
					throw new Error("x");
				},
			),
		).toBeNull();
	});
});

describe("call hold", () => {
	test("the parser keeps a call_hold frame out of the reply text", () => {
		const parser = createCopilotStreamParser();
		const frame =
			'<call_hold>{"intent":"check","language":"en","text":"One moment, let me check."}</call_hold>';
		const events = [
			...parser.push(frame),
			...parser.push("Hello."),
			...parser.flush(),
		];
		expect(events.filter((event) => event.type === "text")).toEqual([
			{ type: "text", text: "Hello." },
		]);
		const hold = events.find((event) => event.type === "call_hold");
		expect(readCallHoldText(hold?.data)).toBe("One moment, let me check.");
		expect(readCallHoldText({ text: "  " })).toBeNull();
	});

	test("a run keeps its first phrase until it is cleared", () => {
		noteCallHold("run", "One moment.");
		noteCallHold("run", "Later.");
		expect(callHoldOf("run")).toBe("One moment.");
		clearCallHold("run");
		expect(callHoldOf("run")).toBeUndefined();
	});

	test("the follower hands the phrase to the reply once, apart from its text", () => {
		let snapshot: VoiceRunSnapshot = { text: "", toolRunning: true };
		const listeners = new Set<() => void>();
		const calls: string[] = [];
		const reply = {
			update: (text: string) => calls.push(`update:${text}`),
			flush: () => calls.push("flush"),
			end: () => calls.push("end"),
			cancel: () => calls.push("cancel"),
			hold: (text: string) => calls.push(`hold:${text}`),
		};
		followVoiceReply(
			reply,
			{
				subscribe: (listener) => {
					listeners.add(listener);
					return () => listeners.delete(listener);
				},
				read: () => snapshot,
			},
			new Promise(() => {}),
		);
		snapshot = { text: "", toolRunning: true, hold: "One moment." };
		for (const listener of listeners) listener();
		for (const listener of listeners) listener();
		expect(calls.filter((call) => call.startsWith("hold:"))).toEqual([
			"hold:One moment.",
		]);
		expect(calls.some((call) => call.startsWith("update:"))).toBe(false);
	});
});
