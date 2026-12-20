import { describe, expect, test, vi } from "bun:test";
import {
	MAX_WIDGET_REALTIME_SESSIONS,
	type RealtimeEventPayload,
	type RealtimeResultPayload,
	createEnvelope,
	createWidgetRealtimeClient,
} from "@flow-like/widget-sdk";
import type {
	WidgetRealtimeHandle,
	openWidgetRealtime,
} from "../../lib/realtime/app-realtime";
import type { IBackendState } from "../../state/backend-state";
import {
	createMicroWidgetRealtime,
	widgetRealtimeScope,
} from "./micro-widget-realtime";
import type { MicroWidgetFrameMount } from "./use-micro-widget-grant";

const peerId = "a".repeat(32);
const backend = {
	registryState: { appRealtime: async () => ({}) },
} as unknown as IBackendState;
const frame: MicroWidgetFrameMount = {
	kind: "grant",
	packageId: "example.scores",
	packageVersion: "1.0.0",
	widgetId: "scores",
	bundleHash: "b".repeat(64),
	grant: "test-grant",
	runtime: null,
	notice: null,
	invalidReason: null,
	policy: { realtime: true, realtimePublish: true, realtimePeers: true },
};
const scope = {
	backend,
	appId: "app",
	accountId: "account",
	packageId: frame.packageId,
	packageVersion: frame.packageVersion,
	bundleHash: "b".repeat(64),
	widgetId: frame.widgetId,
};
const join = { op: "join", requestId: "s", name: "scores" };
const subscribe = {
	op: "subscribe",
	requestId: "s",
	name: "scores",
	publish: false,
};

function setup(capabilities = frame.policy, open?: typeof openWidgetRealtime) {
	const results: RealtimeResultPayload[] = [];
	const events: RealtimeEventPayload[] = [];
	const handle = {
		close: vi.fn(),
		publish: vi.fn(async (_value: unknown) => {}),
		send: vi.fn(),
		broadcast: vi.fn(),
		setPresence: vi.fn(),
		peerId,
	};
	const start = vi.fn<typeof openWidgetRealtime>(open ?? (async () => handle));
	const bridge = createMicroWidgetRealtime({
		scope,
		capabilities,
		open: start,
		result: (v) => results.push(v),
		event: (v) => events.push(v),
	});
	function request(value: unknown) {
		bridge.handle(
			createEnvelope("realtime:request", value as never, "nonce", "instance"),
		);
	}
	return { results, events, bridge, request, start, handle };
}

describe("widget realtime host", () => {
	test("requires a real app, backend, live grant and a verified bundle identity", () => {
		expect(widgetRealtimeScope(backend, frame, "app", "account", true)).toEqual(
			scope,
		);
		const resolve = (changes: Partial<MicroWidgetFrameMount>) =>
			widgetRealtimeScope(
				backend,
				{ ...frame, ...changes },
				"app",
				"account",
				true,
			);
		expect(resolve({ kind: "legacy" })).toBeUndefined();
		expect(resolve({ grant: null })).toBeUndefined();
		expect(resolve({ bundleHash: null })).toBeUndefined();
		expect(resolve({ packageVersion: "" })).toBeUndefined();
		expect(resolve({ policy: { storage: true } })).toBeUndefined();
		expect(
			widgetRealtimeScope(backend, frame, undefined, "account", true),
		).toBeUndefined();
		expect(
			widgetRealtimeScope(backend, frame, "app", undefined, true),
		).toBeUndefined();
		expect(
			widgetRealtimeScope(backend, frame, "app", "account", false),
		).toBeUndefined();
		expect(
			widgetRealtimeScope({} as IBackendState, frame, "app", "account", true),
		).toBeUndefined();
	});

	test("rejects ungranted, malformed and cross-scope requests before opening a transport", () => {
		const { request, start, results } = setup({ realtime: true });
		request(join);
		request({ ...subscribe, requestId: "w", publish: true });
		request({ ...subscribe, requestId: "x", appId: "other" });
		request({ ...subscribe, requestId: "y", name: "*" });
		request({ ...subscribe, requestId: "z", name: "board:42" });
		expect(start).not.toHaveBeenCalled();
		expect(results).toEqual([
			{ requestId: "s", ok: false, error: "not-granted" },
			{ requestId: "w", ok: false, error: "not-granted" },
			{ requestId: "x", ok: false, error: "invalid" },
			{ requestId: "y", ok: false, error: "invalid" },
			{ requestId: "z", ok: false, error: "invalid" },
		]);
	});

	test("delivers only public channel fields, enforces read-only sessions and closes once", async () => {
		const { request, start, events, results, handle } = setup();
		request(subscribe);
		await Promise.resolve();
		expect(results).toEqual([{ requestId: "s", ok: true }]);
		const [options, emit, signal] = start.mock.calls[0];
		expect(options).toEqual({
			...scope,
			name: "scores",
			kind: "channel",
			publish: false,
		});
		emit("joined", { peerId });
		emit("signal", { token: "secret" });
		emit("message", {
			id: "1",
			sender: { type: "widget", id: "alias", account: "private" },
			timestamp: 42,
			data: { type: "workflow" },
			token: "secret",
		});
		emit("reset", {});
		expect(events).toEqual([
			{
				sessionId: "s",
				event: {
					type: "message",
					id: "1",
					sender: { type: "widget", id: "alias" },
					timestamp: 42,
					data: { type: "workflow" },
				},
			},
			{ sessionId: "s", event: { type: "reset" } },
		]);
		request({ op: "publish", requestId: "p", sessionId: "s", json: "true" });
		request({ op: "broadcast", requestId: "b", sessionId: "s", json: "true" });
		expect(
			results.slice(-2).every((r) => !r.ok && r.error === "not-granted"),
		).toBe(true);
		expect(handle.publish).not.toHaveBeenCalled();
		expect(handle.broadcast).not.toHaveBeenCalled();
		request({ op: "close", sessionId: "s" });
		request({ op: "close", sessionId: "s" });
		emit("reset", {});
		expect(events).toHaveLength(2);
		expect(signal.aborted).toBe(true);
		expect(handle.close).toHaveBeenCalledTimes(1);
	});

	test("rejects malformed peer ids, wrong operation, large presence and invalid JSON", async () => {
		const { request, handle, results } = setup();
		request(join);
		await Promise.resolve();
		expect(results[0]).toEqual({ requestId: "s", ok: true, peerId });
		const send = { op: "send", sessionId: "s", peerId, json: '{"n":1}' };
		request({ ...send, requestId: "a", peerId: "invalid" });
		request({ op: "publish", requestId: "b", sessionId: "s", json: "null" });
		request({
			op: "presence",
			requestId: "c",
			sessionId: "s",
			json: JSON.stringify("é".repeat(512)),
		});
		request({ ...send, requestId: "d", json: "{" });
		request({ ...send, requestId: "e", json: "1e1000" });
		request({ ...send, requestId: "f" });
		expect(handle.send).toHaveBeenCalledTimes(1);
		expect(handle.send).toHaveBeenCalledWith(peerId, { n: 1 });
		expect(handle.publish).not.toHaveBeenCalled();
		expect(handle.setPresence).not.toHaveBeenCalled();
		expect(results.slice(1).map((r) => (r.ok ? "ok" : r.error))).toEqual([
			"invalid",
			"not-granted",
			"too-large",
			"invalid",
			"invalid",
			"ok",
		]);
	});

	test("aborts pending joins and discards late events and handles after reset", async () => {
		let resolve!: (handle: WidgetRealtimeHandle) => void;
		const { request, start, events, results, bridge, handle } = setup(
			undefined,
			() =>
				new Promise((r) => {
					resolve = r;
				}),
		);
		request(join);
		const [, emit, signal] = start.mock.calls[0];
		bridge.reset();
		expect(signal.aborted).toBe(true);
		emit("joined", { peerId });
		resolve(handle);
		await Promise.resolve();
		expect(events).toHaveLength(0);
		expect(results).toHaveLength(0);
		expect(handle.close).toHaveBeenCalledTimes(1);
	});

	test("bounds pending joins and active connections per document", async () => {
		const { request, start, results, bridge } = setup();
		for (let i = 0; i < MAX_WIDGET_REALTIME_SESSIONS + 1; i++)
			request({ ...join, requestId: String(i) });
		expect(start).toHaveBeenCalledTimes(MAX_WIDGET_REALTIME_SESSIONS);
		expect(results[0]).toMatchObject({ ok: false, error: "busy" });
		await Promise.resolve();
		bridge.dispose();
		expect(start.mock.calls.every(([, , signal]) => signal.aborted)).toBe(true);
	});

	test("connects the actual SDK client and host, then revokes all handles on disposal", async () => {
		const publish = vi.fn(async (_data: unknown) => {});
		const close = vi.fn();
		const broadcast = vi.fn();
		const presence = vi.fn();
		const events: RealtimeEventPayload["event"][] = [];
		const client = createWidgetRealtimeClient(
			(type, payload) =>
				host.handle(createEnvelope(type, payload, "nonce", "widget")),
			() => frame.policy,
		);
		const host = createMicroWidgetRealtime({
			scope,
			capabilities: frame.policy,
			open: async ({ kind }) =>
				kind === "channel"
					? { publish, close }
					: { peerId, broadcast, setPresence: presence, close },
			result: (result) =>
				client.handle(
					createEnvelope("realtime:result", result, "nonce", "widget"),
				),
			event: (payload) =>
				client.handle(
					createEnvelope("realtime:event", payload, "nonce", "widget"),
				),
		});
		const channel = await client.realtime.subscribe(
			"scores",
			(event) => events.push(event),
			{ publish: true },
		);
		const room = await client.realtime.join("game", (event) =>
			events.push(event),
		);
		await channel.publish({ score: 42 });
		await room.broadcast("hello");
		await room.setPresence({ active: true });
		expect(publish).toHaveBeenCalledWith({ score: 42 });
		expect(broadcast).toHaveBeenCalledWith("hello");
		expect(presence).toHaveBeenCalledWith({ active: true });
		host.dispose();
		expect(close).toHaveBeenCalledTimes(2);
		expect(events.map((e) => e.type)).toEqual(["closed", "closed"]);
		await expect(channel.publish({})).rejects.toMatchObject({ code: "closed" });
		await expect(room.broadcast({})).rejects.toMatchObject({ code: "closed" });
	});
});
