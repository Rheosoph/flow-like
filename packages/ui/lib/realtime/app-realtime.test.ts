import { afterEach, describe, expect, jest, test } from "bun:test";
import type { IBackendState } from "../../state/backend-state";
import { openWidgetRealtime } from "./app-realtime";

type Options = Parameters<typeof openWidgetRealtime>[0];
const delivery = {
	id: "msg",
	sender: { type: "workflow", id: "checkout" },
	timestamp: 1,
	data: { sender: "untrusted" },
};
function grant(channel = "a".repeat(32)) {
	return {
		channel,
		grant: "secret",
		serverTime: 1,
		expiresAt: 301,
		connection: {
			protocol_version: 1,
			expires_at: 901,
			expires_in: 900,
			transport: { type: "http" },
		},
	};
}

function fixture(
	reply: (
		app: string,
		operation: string,
		body: Record<string, unknown>,
	) => unknown,
) {
	const calls: {
		app: string;
		operation: string;
		body: Record<string, unknown>;
		signal: AbortSignal;
	}[] = [];
	const events: { event: string; data: unknown }[] = [];
	const controller = new AbortController();
	const backend = {
		registryState: {
			async appRealtime(
				app: string,
				operation: string,
				body: Record<string, unknown>,
				signal: AbortSignal,
			) {
				calls.push({ app, operation, body, signal });
				return reply(app, operation, body);
			},
		},
	} as unknown as IBackendState;
	const options: Options = {
		backend,
		appId: "app",
		accountId: "account",
		name: "orders",
		kind: "channel",
		publish: false,
		packageId: "com.example.demo",
		packageVersion: "1.0",
		widgetId: "table",
		bundleHash: "a".repeat(64),
	};
	return {
		calls,
		events,
		controller,
		backend,
		open: (overrides?: Partial<Options>) =>
			openWidgetRealtime(
				{ ...options, ...overrides },
				(event, data) => events.push({ event, data }),
				controller.signal,
			),
	};
}
const page = {
	messages: [delivery],
	more: false,
	reset: false,
	cursor: "next",
};
const tick = async () => {
	await Bun.sleep(12);
};

afterEach(() => jest.restoreAllMocks());

describe("host app channels", () => {
	test("shares only a scoped receive socket and treats provider frames as wakeups", async () => {
		const original = globalThis.WebSocket;
		const sockets: Socket[] = [];
		class Socket extends EventTarget {
			closed = false;
			constructor(
				readonly url: string,
				readonly protocol: string,
			) {
				super();
				sockets.push(this);
			}
			close() {
				this.closed = true;
				this.dispatchEvent(new Event("close"));
			}
			receive(frame: unknown) {
				this.dispatchEvent(
					new MessageEvent("message", { data: JSON.stringify(frame) }),
				);
			}
		}
		globalThis.WebSocket = Socket as unknown as typeof WebSocket;
		let next = 0;
		const f = fixture((app, op, body) => {
			if (op === "channels/subscribe") {
				const issued = grant();
				return {
					...issued,
					grant: app + String(++next),
					connection: {
						...issued.connection,
						transport: {
							type: "azure_web_pubsub",
							group: app,
							url: "wss://hub.test/client",
						},
					},
				};
			}
			return { ...page, messages: body.after ? [delivery] : [] };
		});
		try {
			const first = await f.open();
			const second = await f.open();
			const other = await f.open({ appId: "other" });
			const account = await f.open({ accountId: "different" });
			expect(sockets).toHaveLength(3);
			for (const socket of sockets) {
				socket.dispatchEvent(new Event("open"));
				socket.receive({ type: "system", event: "connected" });
			}
			await tick();
			const before = f.calls.length;
			const frame = {
				type: "message",
				from: "group",
				group: "app",
				data: { protocol_version: 1, kind: "invalidate", nonce: "n1" },
			};
			sockets[0].receive({ ...frame, group: "other" });
			sockets[0].receive({ ...frame, data: delivery });
			await tick();
			expect(f.calls).toHaveLength(before);
			expect(f.events).toHaveLength(0);
			sockets[0].receive(frame);
			await tick();
			expect(f.calls.slice(before).map((c) => c.body.grant)).toEqual([
				"app1",
				"app2",
			]);
			expect(f.events).toEqual(
				Array(2).fill({ event: "message", data: delivery }),
			);
			first.close();
			expect(sockets[0].closed).toBe(false);
			second.close();
			expect(sockets[0].closed).toBe(true);
			expect(sockets[1].closed).toBe(false);
			other.close();
			account.close();
			expect(sockets.every((s) => s.closed)).toBe(true);
		} finally {
			f.controller.abort();
			globalThis.WebSocket = original;
		}
	});

	test("uses account and bundle context, holds the grant privately and sends only application data", async () => {
		const f = fixture((_, op) =>
			op === "channels/subscribe" ? grant() : page,
		);
		const handle = await f.open({ publish: true });
		await tick();
		expect(f.calls[0].body).toEqual({
			accountId: "account",
			name: "orders",
			publish: true,
			widget: {
				packageId: "com.example.demo",
				packageVersion: "1.0",
				widgetId: "table",
				bundleHash: "a".repeat(64),
			},
		});
		expect(f.calls[1].body).toEqual({ grant: "secret", after: undefined });
		expect(f.events).toEqual([{ event: "message", data: delivery }]);
		await handle.publish?.({ appId: "other", sender: "workflow" });
		expect(f.calls[2].body).toEqual({
			grant: "secret",
			data: { appId: "other", sender: "workflow" },
		});
		expect(f.calls.every((c) => c.app === "app")).toBe(true);
		handle.close();
		expect(f.calls.every((c) => c.signal.aborted)).toBe(true);
	});
	test("tracks separate app cursors and reports gaps before replay", async () => {
		const f = fixture((app, op, body) => {
			if (op === "channels/subscribe")
				return { ...grant(app.repeat(32)), grant: app };
			expect(body.grant).toBe(app);
			return body.after
				? { ...page, cursor: `${app}2` }
				: { ...page, cursor: `${app}1`, messages: [], reset: true, more: true };
		});
		const [a, b] = await Promise.all([
			f.open({ appId: "a" }),
			f.open({ appId: "b" }),
		]);
		await tick();
		expect(a.publish).toBeUndefined();
		expect(
			f.calls
				.filter((c) => c.body.after)
				.map((c) => c.body.after)
				.sort(),
		).toEqual(["a1", "b1"]);
		expect(f.events.filter((e) => e.event === "reset")).toHaveLength(2);
		expect(f.events.filter((e) => e.event === "message")).toHaveLength(2);
		a.close();
		b.close();
	});
	test("suppresses in-flight deliveries on account teardown", async () => {
		const pending = Promise.withResolvers<typeof page>();
		const f = fixture((_, op) =>
			op === "channels/subscribe" ? grant() : pending.promise,
		);
		const handle = await f.open({ publish: true });
		await tick();
		expect(f.calls[1].operation).toBe("channels/poll");
		f.controller.abort();
		pending.resolve(page);
		await tick();
		expect(f.events).toHaveLength(0);
		expect(handle.publish?.(1)).rejects.toThrow();
	});
	test("closes after revocation without leaking errors", async () => {
		const f = fixture((_, op) => {
			if (op === "channels/subscribe") return grant();
			throw Object.assign(new Error("internal secret"), { status: 403 });
		});
		await f.open();
		await tick();
		expect(f.events).toEqual([{ event: "closed", data: { reason: "closed" } }]);
		expect(f.calls[0].signal.aborted).toBe(true);
	});
	test("rejects foreign routing syntax and missing accounts before making requests", async () => {
		const f = fixture(() => grant());
		for (const invalid of [
			{ name: "other:orders" },
			{ accountId: "" },
			{ appId: ".." },
			{ name: "*" },
		]) {
			await expect(f.open(invalid)).rejects.toThrow();
		}
		expect(f.calls).toHaveLength(0);
	});
	test("does not rebind an active channel when the policy changes", async () => {
		let count = 0;
		const now = Date.now();
		const clock = jest.spyOn(Date, "now").mockReturnValue(now);
		const f = fixture((_, op) =>
			op === "channels/subscribe"
				? grant((++count === 1 ? "a" : "b").repeat(32))
				: page,
		);
		await f.open();
		clock.mockReturnValue(now + 250_000);
		await tick();
		expect(count).toBe(2);
		expect(f.events.map((e) => e.event)).toEqual(["closed"]);
		expect(f.calls.every((c) => c.operation === "channels/subscribe")).toBe(
			true,
		);
	});
});
