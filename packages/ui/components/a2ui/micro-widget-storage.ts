import {
	type FlwEnvelope,
	MAX_WIDGET_STORAGE_BATCH_BYTES,
	MAX_WIDGET_STORAGE_BATCH_OPS,
	MAX_WIDGET_STORAGE_IN_FLIGHT,
	MAX_WIDGET_STORAGE_LIST,
	MAX_WIDGET_STORAGE_VALUE_BYTES,
	type StorageRequestPayload,
	type StorageResultPayload,
	type StorageWireOp,
	type WidgetStorageErrorCode,
	isValidWidgetStorageKey,
} from "@flow-like/widget-sdk";
import {
	type WidgetStorageBackend,
	WidgetStorageQuotaError,
	type WidgetStorageScope,
	indexedDbWidgetStorage,
	widgetStorageValueBytes,
} from "../../lib/widget-storage/store";

const REQUEST_ID = /^[a-zA-Z0-9_-]{1,128}$/;

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function optionalKey(value: unknown): value is string | undefined {
	return value === undefined || value === "" || isValidWidgetStorageKey(value);
}

function readOps(value: unknown): StorageWireOp[] | null {
	if (
		!Array.isArray(value) ||
		value.length === 0 ||
		value.length > MAX_WIDGET_STORAGE_BATCH_OPS
	)
		return null;
	let total = 0;
	const ops: StorageWireOp[] = [];
	for (const item of value) {
		if (!isRecord(item) || !isValidWidgetStorageKey(item.key)) return null;
		if (item.op === "delete") {
			ops.push({ op: "delete", key: item.key });
			continue;
		}
		if (
			item.op !== "set" ||
			!(typeof item.value === "string" || item.value instanceof ArrayBuffer)
		)
			return null;
		const size = widgetStorageValueBytes(item.value);
		if (size > MAX_WIDGET_STORAGE_VALUE_BYTES) return null;
		total += size;
		ops.push({ op: "set", key: item.key, value: item.value });
	}
	return total > MAX_WIDGET_STORAGE_BATCH_BYTES ? null : ops;
}

/** A well-formed request, or null; a widget never reaches the store with anything else. */
export function readStorageRequest(
	value: unknown,
): StorageRequestPayload | null {
	if (
		!isRecord(value) ||
		typeof value.requestId !== "string" ||
		!REQUEST_ID.test(value.requestId)
	)
		return null;
	const requestId = value.requestId;
	switch (value.op) {
		case "get":
			return Array.isArray(value.keys) &&
				value.keys.length > 0 &&
				value.keys.length <= MAX_WIDGET_STORAGE_BATCH_OPS &&
				value.keys.every(isValidWidgetStorageKey)
				? { requestId, op: "get", keys: value.keys }
				: null;
		case "batch": {
			const ops = readOps(value.ops);
			return ops ? { requestId, op: "batch", ops } : null;
		}
		case "list": {
			const { prefix, after, limit } = value;
			if (!optionalKey(prefix) || !optionalKey(after)) return null;
			if (
				limit !== undefined &&
				(!Number.isInteger(limit) ||
					(limit as number) < 1 ||
					(limit as number) > MAX_WIDGET_STORAGE_LIST)
			)
				return null;
			return {
				requestId,
				op: "list",
				...(prefix ? { prefix } : {}),
				...(after ? { after } : {}),
				...(limit !== undefined ? { limit: limit as number } : {}),
			};
		}
		case "clear":
			return optionalKey(value.prefix)
				? {
						requestId,
						op: "clear",
						...(value.prefix ? { prefix: value.prefix } : {}),
					}
				: null;
		case "usage":
			return { requestId, op: "usage" };
		default:
			return null;
	}
}

function errorCode(error: unknown): WidgetStorageErrorCode {
	if (error instanceof WidgetStorageQuotaError) return "quota";
	const named = error as { name?: unknown; inner?: { name?: unknown } } | null;
	return named?.name === "QuotaExceededError" ||
		named?.inner?.name === "QuotaExceededError"
		? "quota"
		: "failed";
}

async function run(
	store: WidgetStorageBackend,
	scope: WidgetStorageScope,
	request: StorageRequestPayload,
): Promise<StorageResultPayload> {
	const { requestId } = request;
	switch (request.op) {
		case "get": {
			const values = await store.get(scope, request.keys);
			return {
				requestId,
				ok: true,
				values: values.map((value) => value ?? null),
			};
		}
		case "batch":
			return {
				requestId,
				ok: true,
				usage: await store.batch(scope, request.ops),
			};
		case "list":
			return {
				requestId,
				ok: true,
				...(await store.list(scope, {
					prefix: request.prefix,
					after: request.after,
					limit: request.limit,
				})),
			};
		case "clear":
			return {
				requestId,
				ok: true,
				usage: await store.clear(scope, request.prefix),
			};
		case "usage":
			return { requestId, ok: true, usage: await store.usage(scope) };
	}
}

/**
 * Host side of `storage:request`: keeps a widget's data in this browser,
 * scoped to the user, the app and the widget's package. One per document.
 */
export function createMicroWidgetStorage(options: {
	readonly enabled: () => boolean;
	/** Undefined outside an app, where there is no scope to keep data in. */
	readonly scope: () => WidgetStorageScope | undefined;
	readonly result: (payload: StorageResultPayload) => void;
	readonly store?: WidgetStorageBackend;
}) {
	const store = options.store ?? indexedDbWidgetStorage;
	const inFlight = new Set<string>();
	let disposed = false;

	const fail = (requestId: string, error: WidgetStorageErrorCode) =>
		options.result({ requestId, ok: false, error });

	return {
		handle(envelope: FlwEnvelope) {
			if (disposed || envelope.type !== "storage:request") return;
			const request = readStorageRequest(envelope.payload);
			if (!request) {
				const payload: unknown = envelope.payload;
				const requestId = isRecord(payload) ? payload.requestId : undefined;
				if (typeof requestId === "string" && REQUEST_ID.test(requestId))
					fail(requestId, "invalid");
				return;
			}
			if (inFlight.has(request.requestId)) return;
			if (!options.enabled()) return fail(request.requestId, "not-granted");
			const scope = options.scope();
			if (!scope) return fail(request.requestId, "unavailable");
			if (inFlight.size >= MAX_WIDGET_STORAGE_IN_FLIGHT)
				return fail(request.requestId, "busy");
			inFlight.add(request.requestId);
			void run(store, scope, request)
				.then(
					(result) => {
						if (!disposed) options.result(result);
					},
					(error: unknown) => {
						if (!disposed) fail(request.requestId, errorCode(error));
					},
				)
				.finally(() => inFlight.delete(request.requestId));
		},
		dispose() {
			disposed = true;
			inFlight.clear();
		},
	};
}
