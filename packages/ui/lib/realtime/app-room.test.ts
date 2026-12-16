import { afterEach, beforeEach, describe, expect, jest, test } from "bun:test";
import { type AppRoomAccess, openAppRoom } from "./app-room";

const peerId = "1".repeat(32);
const otherPeerId = "2".repeat(32);
const access = (): AppRoomAccess => ({
	jwt: "private.grant.token",
	topic: `app-room:${"f".repeat(32)}:v1`,
	peer_id: peerId,
	expires_at: Math.floor(Date.now() / 1000) + 300,
	signaling_servers: ["wss://signal.example"],
});
const certificate = {
	getFingerprints: () => [
		{ algorithm: "sha-256", value: Array(32).fill("AB").join(":") },
	],
};

class Socket {
	static OPEN = 1;
	static sockets: Socket[] = [];
	protocol = "flowlike.realtime.v1";
	readyState = Socket.OPEN;
	bufferedAmount = 0;
	onopen?: () => void;
	onmessage?: (event: { data: string }) => void;
	sent: string[] = [];
	constructor(
		readonly url: string,
		readonly protocols: string[],
	) {
		Socket.sockets.push(this);
		queueMicrotask(() => this.onopen?.());
	}
	send(text: string) {
		this.sent.push(text);
		if (JSON.parse(text).type === "ping")
			queueMicrotask(() => this.onmessage?.({ data: '{"type":"pong"}' }));
	}
	close() {
		this.readyState = 3;
	}
}

const originalRtc = globalThis.RTCPeerConnection;
const originalSocket = globalThis.WebSocket;
let controller: AbortController;

beforeEach(() => {
	jest.useFakeTimers();
	controller = new AbortController();
	Socket.sockets = [];
	Object.assign(globalThis, {
		RTCPeerConnection: { generateCertificate: async () => certificate },
		WebSocket: Socket,
	});
});
afterEach(() => {
	controller.abort();
	Object.assign(globalThis, {
		RTCPeerConnection: originalRtc,
		WebSocket: originalSocket,
	});
	jest.useRealTimers();
});

describe("host app room lifecycle", () => {
	test("sends a canonical fingerprint and keeps grants off the URL and event stream", async () => {
		const events: unknown[] = [];
		const room = await openAppRoom(
			async (fp) => {
				expect(fp).toBe("ab".repeat(32));
				return access();
			},
			(type, data) => events.push({ type, data }),
			controller.signal,
		);
		expect(room.peerId).toBe(peerId);
		const socket = Socket.sockets[0];
		expect(socket.url).toMatch(
			/^wss:\/\/signal\.example\/ws\/session\/[\w-]{32}$/,
		);
		expect(socket.protocols).toEqual([
			"flowlike.realtime.v1",
			"flowlike.jwt.private.grant.token",
		]);
		expect(JSON.parse(socket.sent[0])).toEqual({
			type: "subscribe",
			topics: [access().topic],
		});
		expect(() => room.send(otherPeerId, "missing")).toThrow();
		expect(() => room.setPresence("🦦".repeat(300))).toThrow();
		expect(() => room.broadcast("x".repeat(16 * 1024))).toThrow();
		room.setPresence({ x: 0 });
		room.broadcast({ message: "not relayed" });
		expect(socket.sent.join("")).not.toContain("not relayed");
		controller.abort();
		room.close();
		expect(socket.readyState).toBe(3);
		expect(events).toEqual([{ type: "closed", data: { reason: "Closed" } }]);
		expect(() => room.broadcast("stale")).toThrow();
	});

	test("closes on a denied renewal, before the existing lease ends", async () => {
		let issued = 0;
		const events: string[] = [];
		const room = await openAppRoom(
			async () => {
				if (++issued > 1) throw new Error("no longer a member");
				return access();
			},
			(type) => events.push(type),
			controller.signal,
		);
		jest.advanceTimersByTime(241_000);
		await Promise.resolve();
		await Promise.resolve();
		expect(issued).toBe(2);
		expect(events).toEqual(["closed"]);
		expect(Socket.sockets[0].readyState).toBe(3);
		expect(() => room.setPresence("old")).toThrow();
	});

	test("closes on schedule even if renewal never returns", async () => {
		let issued = 0;
		const events: string[] = [];
		const room = await openAppRoom(
			async () => {
				if (++issued > 1) return new Promise<AppRoomAccess>(() => {});
				return access();
			},
			(type) => events.push(type),
			controller.signal,
		);
		jest.advanceTimersByTime(301_000);
		expect(events).toEqual(["closed"]);
		expect(() => room.broadcast("stale")).toThrow();
	});

	test("does not start signaling with stale grants or unscoped endpoints", async () => {
		for (const invalid of [
			{ expires_at: 1 },
			{ topic: "app:board" },
			{ peer_id: "invalid" },
			{ signaling_servers: [] },
			{ signaling_servers: ["ws://signal.example"] },
			{ signaling_servers: ["wss://signal.example/ws?secret=1"] },
		]) {
			await expect(
				openAppRoom(
					async () => ({ ...access(), ...invalid }),
					() => {},
					controller.signal,
				),
			).rejects.toThrow();
		}
		expect(Socket.sockets).toHaveLength(0);
	});
});
