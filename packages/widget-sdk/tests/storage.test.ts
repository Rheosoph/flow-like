import { describe, expect, test, vi } from "bun:test";
import {
	type FlwEnvelope,
	type InitCapabilities,
	createEnvelope,
} from "../src/protocol";
import {
	MAX_WIDGET_STORAGE_BATCH_OPS,
	MAX_WIDGET_STORAGE_IN_FLIGHT,
	MAX_WIDGET_STORAGE_VALUE_BYTES,
	type StorageRequestPayload,
	WIDGET_STORAGE_TIMEOUT_MS,
	type WidgetStorageError,
	createWidgetStorageClient,
	isValidWidgetStorageKey,
} from "../src/storage";

const usage = { bytes: 3, entries: 1, quota: 100 };

function setup(capabilities: InitCapabilities = { storage: true }) {
	const messages: FlwEnvelope[] = [];
	let granted = capabilities;
	const client = createWidgetStorageClient(
		(type, payload) => {
			messages.push(createEnvelope(type, payload, "nonce", "instance"));
		},
		() => granted,
	);
	const request = () => messages.at(-1)?.payload as StorageRequestPayload;
	const reply = (result: Record<string, unknown>) =>
		client.handle(
			createEnvelope(
				"storage:result",
				{ requestId: request().requestId, ok: true, ...result },
				"nonce",
				"instance",
			),
		);
	const grant = (next: InitCapabilities) => {
		granted = next;
		client.handle(
			createEnvelope("capabilities:update", next, "nonce", "instance"),
		);
	};
	return { client, storage: client.storage, messages, request, reply, grant };
}

async function rejection(promise: Promise<unknown>) {
	try {
		await promise;
	} catch (error) {
		return error;
	}
	throw new Error("expected a rejection");
}

describe("widget storage client", () => {
	test("gets text and bytes, and undefined for missing keys", async () => {
		const { storage, messages, request, reply } = setup();
		const result = storage.getMany(["prefs", "disk/0", "none"]);
		expect(messages[0]?.type).toBe("storage:request");
		expect(request()).toMatchObject({
			op: "get",
			keys: ["prefs", "disk/0", "none"],
		});
		reply({ values: ["dark", new Uint8Array([1, 2, 3]).buffer, null] });
		const [prefs, disk, missing] = await result;
		expect(prefs).toBe("dark");
		expect(disk).toEqual(new Uint8Array([1, 2, 3]));
		expect(missing).toBeUndefined();
	});

	test("sends a view's own bytes and returns the usage", async () => {
		const { storage, request, reply } = setup();
		const backing = new Uint8Array([9, 1, 2, 3, 9]);
		const result = storage.set("disk/0", backing.subarray(1, 4));
		const sent = request() as Extract<StorageRequestPayload, { op: "batch" }>;
		expect(sent.op).toBe("batch");
		expect(sent.ops[0]?.op).toBe("set");
		const value = (sent.ops[0] as { value: ArrayBuffer }).value;
		expect([...new Uint8Array(value)]).toEqual([1, 2, 3]);
		reply({ usage });
		expect(await result).toEqual(usage);
	});

	test("batches, lists and clears", async () => {
		const { storage, request, reply } = setup();
		const batch = storage.batch([
			{ op: "set", key: "a", value: "x" },
			{ op: "delete", key: "b" },
		]);
		expect(request()).toMatchObject({
			op: "batch",
			ops: [
				{ op: "set", key: "a", value: "x" },
				{ op: "delete", key: "b" },
			],
		});
		reply({ usage });
		await batch;

		const list = storage.list({ prefix: "disk/", limit: 5000 });
		expect(request()).toMatchObject({
			op: "list",
			prefix: "disk/",
			limit: 1000,
		});
		reply({ keys: ["disk/0", "disk/1"], next: "disk/1" });
		expect(await list).toEqual({ keys: ["disk/0", "disk/1"], next: "disk/1" });

		const clear = storage.clear("disk/");
		expect(request()).toMatchObject({ op: "clear", prefix: "disk/" });
		reply({ usage: { ...usage, bytes: 0, entries: 0 } });
		expect((await clear).bytes).toBe(0);
	});

	test("checks keys and sizes before sending", async () => {
		const { storage, messages } = setup();
		expect(await rejection(storage.get(""))).toBeInstanceOf(TypeError);
		expect(await rejection(storage.set("a\nb", "x"))).toBeInstanceOf(TypeError);
		const big = new Uint8Array(MAX_WIDGET_STORAGE_VALUE_BYTES + 1);
		expect(
			((await rejection(storage.set("big", big))) as WidgetStorageError).code,
		).toBe("too-large");
		const many = Array.from(
			{ length: MAX_WIDGET_STORAGE_BATCH_OPS + 1 },
			(_, index) => ({
				op: "delete" as const,
				key: `k${index}`,
			}),
		);
		expect(
			((await rejection(storage.batch(many))) as WidgetStorageError).code,
		).toBe("too-large");
		expect(messages).toHaveLength(0);
		expect(isValidWidgetStorageKey("x".repeat(512))).toBe(true);
		expect(isValidWidgetStorageKey("x".repeat(513))).toBe(false);
	});

	test("refuses without the capability and when it is revoked", async () => {
		const denied = setup({});
		expect(
			((await rejection(denied.storage.usage())) as WidgetStorageError).code,
		).toBe("not-granted");
		const { storage, grant } = setup();
		const pending = storage.usage();
		grant({ storage: false });
		expect(((await rejection(pending)) as WidgetStorageError).code).toBe(
			"not-granted",
		);
	});

	test("maps host errors and unknown codes", async () => {
		const { client, storage, request } = setup();
		const quota = storage.set("a", "x");
		client.handle(
			createEnvelope(
				"storage:result",
				{ requestId: request().requestId, ok: false, error: "quota" },
				"nonce",
				"instance",
			),
		);
		expect(((await rejection(quota)) as WidgetStorageError).code).toBe("quota");
		const odd = storage.usage();
		client.handle(
			createEnvelope(
				"storage:result",
				{ requestId: request().requestId, ok: false, error: "weird" as never },
				"nonce",
				"instance",
			),
		);
		expect(((await rejection(odd)) as WidgetStorageError).code).toBe("failed");
	});

	test("limits requests in flight, times out, and settles on reset and dispose", async () => {
		vi.useFakeTimers();
		try {
			const { client, storage } = setup();
			const waiting = Array.from({ length: MAX_WIDGET_STORAGE_IN_FLIGHT }, () =>
				storage.usage().catch((error: WidgetStorageError) => error.code),
			);
			expect(
				((await rejection(storage.usage())) as WidgetStorageError).code,
			).toBe("busy");
			vi.advanceTimersByTime(WIDGET_STORAGE_TIMEOUT_MS);
			expect(new Set(await Promise.all(waiting))).toEqual(new Set(["timeout"]));

			const replaced = storage.usage();
			client.reset();
			expect(((await rejection(replaced)) as WidgetStorageError).code).toBe(
				"connection-replaced",
			);
			const disposed = storage.usage();
			client.dispose();
			expect(((await rejection(disposed)) as WidgetStorageError).code).toBe(
				"disposed",
			);
			expect(
				((await rejection(storage.usage())) as WidgetStorageError).code,
			).toBe("disposed");
		} finally {
			vi.useRealTimers();
		}
	});
});
