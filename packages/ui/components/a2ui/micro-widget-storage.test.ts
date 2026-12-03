import { describe, expect, test } from "bun:test";
import {
	type StorageResultPayload,
	createEnvelope,
} from "@flow-like/widget-sdk";
import {
	type WidgetStorageBackend,
	WidgetStorageQuotaError,
	type WidgetStorageScope,
	type WidgetStorageValue,
	widgetStorageValueBytes,
} from "../../lib/widget-storage/store";
import {
	createMicroWidgetStorage,
	readStorageRequest,
} from "./micro-widget-storage";

const scope: WidgetStorageScope = {
	userId: "user-1",
	appId: "app-1",
	packageId: "com.flow-like.linux",
};

function memoryStore(quota = 1024): WidgetStorageBackend & {
	scopes: WidgetStorageScope[];
} {
	const values = new Map<string, WidgetStorageValue>();
	const scopes: WidgetStorageScope[] = [];
	const usage = () => {
		let bytes = 0;
		for (const value of values.values())
			bytes += widgetStorageValueBytes(value);
		return { bytes, entries: values.size, quota };
	};
	return {
		scopes,
		async get(at, keys) {
			scopes.push(at);
			return keys.map((key) => values.get(key));
		},
		async batch(at, ops) {
			scopes.push(at);
			const next = new Map(values);
			for (const op of ops) {
				if (op.op === "set") next.set(op.key, op.value);
				else next.delete(op.key);
			}
			let bytes = 0;
			for (const value of next.values())
				bytes += widgetStorageValueBytes(value);
			if (bytes > quota) throw new WidgetStorageQuotaError(bytes, quota);
			values.clear();
			for (const [key, value] of next) values.set(key, value);
			return usage();
		},
		async list(at, { prefix = "" }) {
			scopes.push(at);
			return {
				keys: [...values.keys()].filter((key) => key.startsWith(prefix)).sort(),
			};
		},
		async clear(at, prefix) {
			scopes.push(at);
			for (const key of [...values.keys()]) {
				if (!prefix || key.startsWith(prefix)) values.delete(key);
			}
			return usage();
		},
		async usage(at) {
			scopes.push(at);
			return usage();
		},
	};
}

function harness(
	options: {
		enabled?: boolean;
		scope?: WidgetStorageScope | undefined;
		quota?: number;
	} = {},
) {
	const results: StorageResultPayload[] = [];
	const store = memoryStore(options.quota);
	let enabled = options.enabled ?? true;
	const storage = createMicroWidgetStorage({
		enabled: () => enabled,
		scope: () => ("scope" in options ? options.scope : scope),
		result: (payload) => results.push(payload),
		store,
	});
	const send = (payload: unknown) =>
		storage.handle(
			createEnvelope("storage:request", payload as never, "nonce", "instance"),
		);
	const settled = () => new Promise((resolve) => setTimeout(resolve, 0));
	return {
		storage,
		store,
		results,
		send,
		settled,
		revoke: () => {
			enabled = false;
		},
	};
}

describe("micro widget storage", () => {
	test("sets, gets, lists and clears within the widget's scope", async () => {
		const { send, settled, results, store } = harness();
		send({
			requestId: "a",
			op: "batch",
			ops: [
				{ op: "set", key: "disk/0", value: new Uint8Array([1, 2]).buffer },
				{ op: "set", key: "prefs", value: "dark" },
			],
		});
		await settled();
		send({ requestId: "b", op: "get", keys: ["prefs", "disk/0", "none"] });
		send({ requestId: "c", op: "list", prefix: "disk/" });
		await settled();
		send({ requestId: "d", op: "clear", prefix: "disk/" });
		await settled();
		expect(results[0]).toEqual({
			requestId: "a",
			ok: true,
			usage: { bytes: 10, entries: 2, quota: 1024 },
		});
		expect(results[1]?.values?.[0]).toBe("dark");
		expect(new Uint8Array(results[1]?.values?.[1] as ArrayBuffer)).toEqual(
			new Uint8Array([1, 2]),
		);
		expect(results[1]?.values?.[2]).toBeNull();
		expect(results[2]).toEqual({ requestId: "c", ok: true, keys: ["disk/0"] });
		expect(results[3]?.usage).toEqual({ bytes: 8, entries: 1, quota: 1024 });
		expect(store.scopes.every((at) => at === scope)).toBe(true);
	});

	test("refuses without the capability, outside an app, and after revocation", async () => {
		const denied = harness({ enabled: false });
		denied.send({ requestId: "a", op: "usage" });
		expect(denied.results).toEqual([
			{ requestId: "a", ok: false, error: "not-granted" },
		]);

		const noApp = harness({ scope: undefined });
		noApp.send({ requestId: "a", op: "usage" });
		expect(noApp.results).toEqual([
			{ requestId: "a", ok: false, error: "unavailable" },
		]);

		const later = harness();
		later.revoke();
		later.send({ requestId: "a", op: "usage" });
		expect(later.results[0]?.error).toBe("not-granted");
		expect(later.store.scopes).toHaveLength(0);
	});

	test("maps a full quota to the quota error", async () => {
		const { send, settled, results } = harness({ quota: 4 });
		send({
			requestId: "a",
			op: "batch",
			ops: [{ op: "set", key: "k", value: "too long" }],
		});
		await settled();
		expect(results).toEqual([{ requestId: "a", ok: false, error: "quota" }]);
	});

	test("answers malformed requests with invalid and drops those without an id", () => {
		const { send, results, store } = harness();
		send({ requestId: "a", op: "get", keys: ["bad\u0000key"] });
		send({
			requestId: "b",
			op: "batch",
			ops: [{ op: "set", key: "k", value: 42 }],
		});
		send({ requestId: "c", op: "list", limit: 5000 });
		send({ requestId: "d", op: "drop-database" });
		send({ requestId: "../x", op: "usage" });
		send({ op: "usage" });
		expect(results.map((result) => [result.requestId, result.error])).toEqual([
			["a", "invalid"],
			["b", "invalid"],
			["c", "invalid"],
			["d", "invalid"],
		]);
		expect(store.scopes).toHaveLength(0);
	});

	test("stops answering once disposed", async () => {
		const { storage, send, settled, results } = harness();
		send({ requestId: "a", op: "usage" });
		storage.dispose();
		await settled();
		send({ requestId: "b", op: "usage" });
		expect(results).toHaveLength(0);
	});

	test("reads requests strictly", () => {
		expect(readStorageRequest({ requestId: "a", op: "usage" })).toEqual({
			requestId: "a",
			op: "usage",
		});
		expect(
			readStorageRequest({ requestId: "a", op: "clear", prefix: "" }),
		).toEqual({
			requestId: "a",
			op: "clear",
		});
		expect(
			readStorageRequest({ requestId: "a", op: "get", keys: [] }),
		).toBeNull();
		expect(
			readStorageRequest({ requestId: "a", op: "batch", ops: [] }),
		).toBeNull();
		expect(
			readStorageRequest({
				requestId: "a",
				op: "batch",
				ops: [
					{ op: "set", key: "k", value: new ArrayBuffer(33 * 1024 * 1024) },
				],
			}),
		).toBeNull();
	});
});
