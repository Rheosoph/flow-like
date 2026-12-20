import { describe, expect, test, vi } from "bun:test";
import {
	type FlwEnvelope,
	type InitCapabilities,
	type RealtimeEventPayload,
	type RealtimeRequestPayload,
	WIDGET_REALTIME_TIMEOUT_MS,
	createEnvelope,
	createWidgetRealtimeClient,
	isFlwEnvelope,
} from "../src";

const peerId = "a".repeat(32);
function setup(
	initial: InitCapabilities = {
		realtime: true,
		realtimePublish: true,
		realtimePeers: true,
	},
) {
	let caps = initial;
	const messages: FlwEnvelope[] = [];
	const events: RealtimeEventPayload["event"][] = [];
	const listen = (event: RealtimeEventPayload["event"]) => events.push(event);
	const client = createWidgetRealtimeClient(
		(type, payload) =>
			messages.push(createEnvelope(type, payload, "nonce", "widget")),
		() => caps,
	);
	function request() {
		const value = messages.at(-1)?.payload as RealtimeRequestPayload;
		if (value.op === "close") throw new Error("Expected a request");
		return value;
	}
	function accept() {
		const { requestId, op } = request();
		client.handle(
			createEnvelope(
				"realtime:result",
				{ requestId, ok: true, ...(op === "join" ? { peerId } : {}) },
				"nonce",
				"widget",
			),
		);
		return requestId;
	}
	function emit(sessionId: string, event: RealtimeEventPayload["event"]) {
		client.handle(
			createEnvelope("realtime:event", { sessionId, event }, "nonce", "widget"),
		);
	}
	function grant(next: InitCapabilities) {
		caps = next;
		client.handle(
			createEnvelope("capabilities:update", next, "nonce", "widget"),
		);
	}
	return {
		client,
		realtime: client.realtime,
		messages,
		listen,
		events,
		request,
		accept,
		emit,
		grant,
	};
}

describe("widget realtime", () => {
	test("dispatches channel events only to their subscription and closes once", async () => {
		const { realtime, listen, accept, emit, events, messages } = setup();
		const result = realtime.subscribe("scores", listen);
		const sessionId = accept();
		const channel = await result;
		expect(isFlwEnvelope(messages[0])).toBe(true);
		expect(messages[0]?.payload).toEqual({
			requestId: sessionId,
			op: "subscribe",
			name: "scores",
			publish: false,
		});
		emit("other", { type: "reset" });
		emit(sessionId, { type: "reset" });
		await expect(channel.publish({})).rejects.toMatchObject({
			code: "not-granted",
		});
		channel.close();
		channel.close();
		emit(sessionId, { type: "reset" });
		expect(events).toEqual([{ type: "reset" }]);
		expect(messages).toHaveLength(2);
		expect(messages[1]?.payload).toEqual({ op: "close", sessionId });
	});

	test("requires explicit grants and a logical name", async () => {
		const { realtime, grant, messages, listen } = setup({});
		await expect(realtime.subscribe("scores", listen)).rejects.toMatchObject({
			code: "not-granted",
		});
		await expect(realtime.join("game", listen)).rejects.toMatchObject({
			code: "not-granted",
		});
		grant({ realtime: true });
		await expect(
			realtime.subscribe("scores", listen, { publish: true }),
		).rejects.toMatchObject({ code: "not-granted" });
		await expect(realtime.subscribe("app:other", listen)).rejects.toMatchObject(
			{ code: "invalid" },
		);
		grant({ preview: true, realtime: true, realtimePeers: true });
		await expect(realtime.subscribe("scores", listen)).rejects.toMatchObject({
			code: "not-granted",
		});
		await expect(realtime.join("game", listen)).rejects.toMatchObject({
			code: "not-granted",
		});
		expect(messages).toHaveLength(0);
	});

	test("checks JSON and byte limits before sending data", async () => {
		const { realtime, listen, accept, request, messages } = setup();
		const result = realtime.join("game", listen);
		const sessionId = accept();
		const room = await result;
		expect(room.peerId).toBe(peerId);
		await expect(room.send("bad", {})).rejects.toMatchObject({
			code: "invalid",
		});
		await expect(room.broadcast({ n: Number.NaN })).rejects.toMatchObject({
			code: "invalid",
		});
		await expect(room.broadcast("é".repeat(8192))).rejects.toMatchObject({
			code: "too-large",
		});
		await expect(room.setPresence("a".repeat(1024))).rejects.toMatchObject({
			code: "too-large",
		});
		expect(messages).toHaveLength(1);
		const sent = room.send(peerId, { score: 12 });
		expect(request()).toMatchObject({
			op: "send",
			sessionId,
			peerId,
			json: '{"score":12}',
		});
		accept();
		await sent;
		room.close();
		await expect(room.broadcast({})).rejects.toMatchObject({ code: "closed" });
	});

	test("revocation rejects pending writes and leaves independently granted rooms intact", async () => {
		const { realtime, listen, accept, grant, emit, events } = setup();
		const first = realtime.subscribe("scores", listen, { publish: true });
		accept();
		const second = realtime.join("room", listen);
		const id = accept();
		const channel = await first;
		const room = await second;
		const sent = channel.publish(42);
		grant({ realtime: true, realtimePeers: true });
		await expect(sent).rejects.toMatchObject({ code: "not-granted" });
		emit(id, { type: "presence", peerId, data: true });
		emit(id, { type: "closed", reason: "closed" });
		expect(events).toEqual([
			{ type: "presence", peerId, data: true },
			{ type: "closed", reason: "closed" },
		]);
		await expect(room.broadcast("hello")).rejects.toMatchObject({
			code: "closed",
		});
	});

	test("settles on timeout, a new document and disposal", async () => {
		vi.useFakeTimers();
		try {
			const { client, realtime, listen, messages } = setup();
			const timedOut = realtime.join("table", listen);
			vi.advanceTimersByTime(WIDGET_REALTIME_TIMEOUT_MS);
			await expect(timedOut).rejects.toMatchObject({ code: "timeout" });
			expect(messages.at(-1)?.payload).toMatchObject({ op: "close" });
			const reset = realtime.join("table", listen);
			client.reset();
			await expect(reset).rejects.toMatchObject({ code: "closed" });
			const disposed = realtime.join("table", listen);
			client.dispose();
			await expect(disposed).rejects.toMatchObject({ code: "disposed" });
			await expect(realtime.join("table", listen)).rejects.toMatchObject({
				code: "disposed",
			});
		} finally {
			vi.useRealTimers();
		}
	});
});
