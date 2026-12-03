import type {
	FlwEnvelope,
	FlwMessageType,
	FlwPayloadMap,
	InitCapabilities,
} from "./protocol";

/** A stored value: text, or bytes (always returned as a Uint8Array). */
export type WidgetStorageValue = string | Uint8Array;

/** One change of an atomic {@link WidgetStorage.batch}. */
export type WidgetStorageOp =
	| { op: "set"; key: string; value: WidgetStorageValue | ArrayBuffer }
	| { op: "delete"; key: string };

export interface WidgetStorageUsage {
	/** Bytes this widget's package keeps for the current app and user. */
	bytes: number;
	entries: number;
	quota: number;
}

export interface WidgetStorageListOptions {
	prefix?: string;
	/** The `next` of the previous page. */
	after?: string;
	/** At most 1000. */
	limit?: number;
}

export interface WidgetStorageListResult {
	keys: string[];
	/** Present when more keys follow. */
	next?: string;
}

/**
 * Data the host keeps in its own browser storage for this package, the
 * current app and the current user. Needs the `storage` capability.
 */
export interface WidgetStorage {
	/** The value, or `undefined` when the key has none. */
	get(key: string): Promise<WidgetStorageValue | undefined>;
	getMany(keys: readonly string[]): Promise<(WidgetStorageValue | undefined)[]>;
	set(
		key: string,
		value: WidgetStorageValue | ArrayBuffer,
	): Promise<WidgetStorageUsage>;
	delete(key: string): Promise<WidgetStorageUsage>;
	/** Applies every change or none. */
	batch(ops: readonly WidgetStorageOp[]): Promise<WidgetStorageUsage>;
	/** Keys in order, without values. */
	list(options?: WidgetStorageListOptions): Promise<WidgetStorageListResult>;
	/** Removes the keys under `prefix`, or every key without one. */
	clear(prefix?: string): Promise<WidgetStorageUsage>;
	usage(): Promise<WidgetStorageUsage>;
}

export type StorageWireValue = ArrayBuffer | string;

export type StorageWireOp =
	| { op: "set"; key: string; value: StorageWireValue }
	| { op: "delete"; key: string };

export type StorageRequestBody =
	| { op: "get"; keys: string[] }
	| { op: "batch"; ops: StorageWireOp[] }
	| { op: "list"; prefix?: string; after?: string; limit?: number }
	| { op: "clear"; prefix?: string }
	| { op: "usage" };

export type StorageRequestPayload = { requestId: string } & StorageRequestBody;

export interface StorageResultPayload {
	requestId: string;
	ok: boolean;
	/** `get`: one per key, `null` for a missing key. */
	values?: (StorageWireValue | null)[];
	/** `list`. */
	keys?: string[];
	next?: string;
	/** `batch`, `clear` and `usage`. */
	usage?: WidgetStorageUsage;
	error?: WidgetStorageErrorCode;
}

export type WidgetStorageErrorCode =
	| "not-granted"
	| "invalid"
	| "too-large"
	| "quota"
	| "busy"
	| "unavailable"
	| "failed"
	| "timeout"
	| "connection-replaced"
	| "disposed";

export class WidgetStorageError extends Error {
	constructor(
		readonly code: WidgetStorageErrorCode,
		message: string,
	) {
		super(message);
		this.name = "WidgetStorageError";
	}
}

export const MAX_WIDGET_STORAGE_KEY_LENGTH = 512;
export const MAX_WIDGET_STORAGE_VALUE_BYTES = 32 * 1024 * 1024;
export const MAX_WIDGET_STORAGE_BATCH_BYTES = 64 * 1024 * 1024;
export const MAX_WIDGET_STORAGE_BATCH_OPS = 1000;
export const MAX_WIDGET_STORAGE_LIST = 1000;
export const MAX_WIDGET_STORAGE_IN_FLIGHT = 64;
export const WIDGET_STORAGE_TIMEOUT_MS = 60_000;

const ERROR_MESSAGES: Record<WidgetStorageErrorCode, string> = {
	"not-granted": "Storage is not granted to this widget",
	invalid: "Invalid storage request",
	"too-large": "The value or batch exceeds the storage transfer limit",
	quota: "The storage quota for this app is used up",
	busy: "Too many storage requests are pending",
	unavailable: "Storage is unavailable here",
	failed: "Storage request failed",
	timeout: "Storage request timed out",
	"connection-replaced": "Widget connection replaced",
	disposed: "Widget is disposed",
};

const storageError = (code: WidgetStorageErrorCode) =>
	new WidgetStorageError(code, ERROR_MESSAGES[code]);

/** Keys are 1–512 characters without control characters. */
export function isValidWidgetStorageKey(key: unknown): key is string {
	if (
		typeof key !== "string" ||
		key.length === 0 ||
		key.length > MAX_WIDGET_STORAGE_KEY_LENGTH
	)
		return false;
	for (let index = 0; index < key.length; index++) {
		const code = key.charCodeAt(index);
		if (code < 32 || code === 127) return false;
	}
	return true;
}

function toWire(value: WidgetStorageValue | ArrayBuffer): StorageWireValue {
	if (typeof value === "string" || value instanceof ArrayBuffer) return value;
	return value.slice().buffer;
}

function wireBytes(value: StorageWireValue): number {
	return typeof value === "string" ? value.length * 2 : value.byteLength;
}

function fromWire(
	value: StorageWireValue | null | undefined,
): WidgetStorageValue | undefined {
	if (value == null) return undefined;
	return typeof value === "string" ? value : new Uint8Array(value);
}

function isUsage(value: unknown): value is WidgetStorageUsage {
	const usage = value as WidgetStorageUsage | undefined;
	return (
		typeof usage?.bytes === "number" &&
		typeof usage.entries === "number" &&
		typeof usage.quota === "number"
	);
}

type Pending = {
	op: StorageRequestPayload["op"];
	resolve: (value: StorageResultPayload) => void;
	reject: (reason: Error) => void;
	timer: ReturnType<typeof setTimeout>;
};

/** Talks to the host's storage for this widget instance. */
export function createWidgetStorageClient(
	post: <T extends FlwMessageType>(type: T, payload: FlwPayloadMap[T]) => void,
	capabilities: () => InitCapabilities,
) {
	let sequence = 0;
	let disposed = false;
	const pending = new Map<string, Pending>();

	function settle(id: string, result: StorageResultPayload | Error) {
		const entry = pending.get(id);
		if (!entry) return;
		pending.delete(id);
		clearTimeout(entry.timer);
		if (result instanceof Error) entry.reject(result);
		else entry.resolve(result);
	}

	function rejectAll(code: WidgetStorageErrorCode) {
		for (const id of [...pending.keys()]) settle(id, storageError(code));
	}

	function request(body: StorageRequestBody): Promise<StorageResultPayload> {
		if (disposed) return Promise.reject(storageError("disposed"));
		if (capabilities().storage !== true)
			return Promise.reject(storageError("not-granted"));
		if (pending.size >= MAX_WIDGET_STORAGE_IN_FLIGHT)
			return Promise.reject(storageError("busy"));
		const requestId = `storage-${++sequence}`;
		return new Promise((resolve, reject) => {
			const timer = setTimeout(
				() => settle(requestId, storageError("timeout")),
				WIDGET_STORAGE_TIMEOUT_MS,
			);
			pending.set(requestId, { op: body.op, resolve, reject, timer });
			try {
				post("storage:request", { requestId, ...body });
			} catch {
				settle(requestId, storageError("failed"));
			}
		});
	}

	async function usageOf(
		body: StorageRequestBody,
	): Promise<WidgetStorageUsage> {
		const result = await request(body);
		if (!isUsage(result.usage)) throw storageError("failed");
		return result.usage;
	}

	function checkKeys(keys: readonly unknown[]) {
		if (!keys.every(isValidWidgetStorageKey))
			throw new TypeError("Invalid widget storage key");
	}

	const storage: WidgetStorage = {
		async get(key) {
			return (await storage.getMany([key]))[0];
		},
		async getMany(keys) {
			checkKeys(keys);
			if (keys.length === 0) return [];
			if (keys.length > MAX_WIDGET_STORAGE_BATCH_OPS)
				throw storageError("too-large");
			const result = await request({ op: "get", keys: [...keys] });
			if (!Array.isArray(result.values) || result.values.length !== keys.length)
				throw storageError("failed");
			return result.values.map(fromWire);
		},
		set(key, value) {
			return storage.batch([{ op: "set", key, value }]);
		},
		delete(key) {
			return storage.batch([{ op: "delete", key }]);
		},
		async batch(ops) {
			checkKeys(ops.map((op) => op.key));
			if (ops.length === 0) return storage.usage();
			if (ops.length > MAX_WIDGET_STORAGE_BATCH_OPS)
				throw storageError("too-large");
			let total = 0;
			const wire = ops.map((op): StorageWireOp => {
				if (op.op === "delete") return { op: "delete", key: op.key };
				const value = toWire(op.value);
				const size = wireBytes(value);
				if (size > MAX_WIDGET_STORAGE_VALUE_BYTES)
					throw storageError("too-large");
				total += size;
				return { op: "set", key: op.key, value };
			});
			if (total > MAX_WIDGET_STORAGE_BATCH_BYTES)
				throw storageError("too-large");
			return usageOf({ op: "batch", ops: wire });
		},
		async list(options = {}) {
			if (options.prefix !== undefined && options.prefix !== "")
				checkKeys([options.prefix]);
			if (options.after !== undefined) checkKeys([options.after]);
			const result = await request({
				op: "list",
				...(options.prefix ? { prefix: options.prefix } : {}),
				...(options.after ? { after: options.after } : {}),
				...(options.limit !== undefined
					? {
							limit: Math.min(
								Math.max(1, Math.floor(options.limit)),
								MAX_WIDGET_STORAGE_LIST,
							),
						}
					: {}),
			});
			if (
				!Array.isArray(result.keys) ||
				!result.keys.every((key) => typeof key === "string")
			)
				throw storageError("failed");
			return typeof result.next === "string"
				? { keys: result.keys, next: result.next }
				: { keys: result.keys };
		},
		clear(prefix) {
			if (prefix) checkKeys([prefix]);
			return usageOf(prefix ? { op: "clear", prefix } : { op: "clear" });
		},
		usage() {
			return usageOf({ op: "usage" });
		},
	};

	return {
		storage,
		handle(envelope: FlwEnvelope) {
			if (
				envelope.type === "capabilities:update" &&
				(envelope.payload as InitCapabilities | undefined)?.storage !== true
			) {
				rejectAll("not-granted");
				return;
			}
			if (envelope.type !== "storage:result") return;
			const value = envelope.payload as StorageResultPayload;
			if (
				!value ||
				typeof value.requestId !== "string" ||
				!pending.has(value.requestId)
			)
				return;
			if (value.ok !== true) {
				const code =
					typeof value.error === "string" &&
					Object.hasOwn(ERROR_MESSAGES, value.error)
						? value.error
						: "failed";
				settle(value.requestId, storageError(code));
				return;
			}
			settle(value.requestId, value);
		},
		reset() {
			rejectAll("connection-replaced");
		},
		dispose() {
			disposed = true;
			rejectAll("disposed");
		},
	};
}
