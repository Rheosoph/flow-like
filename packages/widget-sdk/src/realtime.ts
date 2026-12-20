import type {
	FlwEnvelope,
	FlwMessageType,
	FlwPayloadMap,
	InitCapabilities,
} from "./protocol";

type ClosedEvent = { type: "closed"; reason: string };

export type WidgetChannelEvent =
	| {
			type: "message";
			id: string;
			/** Widget senders use a channel-specific pseudonym assigned by the server. */
			sender: { type: "widget" | "workflow"; id: string };
			/** Unix time in milliseconds. */
			timestamp: number;
			data: unknown;
	  }
	| { type: "reset" }
	| ClosedEvent;

export type WidgetRoomEvent =
	| { type: "joined" | "left"; peerId: string }
	| { type: "message" | "presence"; peerId: string; data: unknown }
	| ClosedEvent;

export interface WidgetChannel {
	/** Requires a subscription opened with `{ publish: true }`. */
	publish(data: unknown): Promise<void>;
	close(): void;
}

export interface WidgetRoom {
	readonly peerId: string;
	send(peerId: string, data: unknown): Promise<void>;
	broadcast(data: unknown): Promise<void>;
	setPresence(data: unknown): Promise<void>;
	close(): void;
}

export interface WidgetRealtime {
	/** Subscribe to one named channel configured for this widget in the app. */
	subscribe(
		name: string,
		listen: (event: WidgetChannelEvent) => void,
		options?: { publish?: boolean },
	): Promise<WidgetChannel>;
	/** Join an app room for peer data and presence. */
	join(
		name: string,
		listen: (event: WidgetRoomEvent) => void,
	): Promise<WidgetRoom>;
}

export const MAX_WIDGET_REALTIME_SESSIONS = 8;
export const MAX_WIDGET_REALTIME_IN_FLIGHT = 32;
export const MAX_WIDGET_REALTIME_BYTES = 16 * 1024;
export const MAX_WIDGET_PRESENCE_BYTES = 1024;
export const WIDGET_REALTIME_TIMEOUT_MS = 30_000;

export function isWidgetRealtimeName(name: unknown): name is string {
	return typeof name === "string" && /^[a-zA-Z0-9_-]{1,64}$/.test(name);
}

export function isWidgetPeerId(peerId: unknown): peerId is string {
	return typeof peerId === "string" && /^[a-f0-9]{32}$/.test(peerId);
}

export type WidgetRealtimeErrorCode =
	| "not-granted"
	| "invalid"
	| "too-large"
	| "busy"
	| "closed"
	| "timeout"
	| "failed"
	| "disposed";

export class WidgetRealtimeError extends Error {
	constructor(readonly code: WidgetRealtimeErrorCode) {
		super(`Widget realtime request failed (${code})`);
		this.name = "WidgetRealtimeError";
	}
}

type OpenRequest =
	| { op: "subscribe"; name: string; publish: boolean }
	| { op: "join"; name: string };

// JSON text keeps the wire format bounded even for cyclic or aliased structured clones.
type WriteRequest =
	| {
			op: "publish" | "broadcast" | "presence";
			sessionId: string;
			json: string;
	  }
	| { op: "send"; sessionId: string; peerId: string; json: string };

export type RealtimeRequestPayload =
	| ({ requestId: string } & (OpenRequest | WriteRequest))
	| { op: "close"; sessionId: string };

export type RealtimeResultPayload =
	| { requestId: string; ok: true; peerId?: string }
	| { requestId: string; ok: false; error: WidgetRealtimeErrorCode };

export interface RealtimeEventPayload {
	sessionId: string;
	event: WidgetChannelEvent | WidgetRoomEvent;
}

type Session = {
	listen: (event: WidgetChannelEvent | WidgetRoomEvent) => void;
	request: OpenRequest;
};

type Pending = {
	sessionId: string;
	resolve: (result: string | undefined) => void;
	reject: (error: Error) => void;
	timer: ReturnType<typeof setTimeout>;
};

function granted(caps: InitCapabilities, request: OpenRequest): boolean {
	if (caps.preview) return false;
	return request.op === "join"
		? caps.realtimePeers === true
		: caps.realtime === true &&
				(!request.publish || caps.realtimePublish === true);
}

function encodeData(value: unknown, limit: number): string {
	let json: string;
	try {
		json = JSON.stringify(value, (_key, item) => {
			if (
				typeof item === "undefined" ||
				typeof item === "symbol" ||
				typeof item === "function" ||
				(typeof item === "number" && !Number.isFinite(item))
			)
				throw new TypeError();
			return item;
		});
	} catch {
		throw new WidgetRealtimeError("invalid");
	}
	if (json.length > limit || new TextEncoder().encode(json).length > limit)
		throw new WidgetRealtimeError("too-large");
	return json;
}

export function createWidgetRealtimeClient(
	post: <T extends FlwMessageType>(type: T, payload: FlwPayloadMap[T]) => void,
	capabilities: () => InitCapabilities,
) {
	const sessions = new Map<string, Session>();
	const pending = new Map<string, Pending>();
	let sequence = 0;
	let disposed = false;

	function settle(result: RealtimeResultPayload) {
		const entry = pending.get(result.requestId);
		if (!entry) return;
		pending.delete(result.requestId);
		clearTimeout(entry.timer);
		if (result.ok) entry.resolve(result.peerId);
		else entry.reject(new WidgetRealtimeError(result.error));
	}

	function close(
		sessionId: string,
		reason: WidgetRealtimeErrorCode,
		notifyHost = true,
	) {
		if (!sessions.delete(sessionId)) return;
		for (const [requestId, entry] of pending) {
			if (entry.sessionId === sessionId)
				settle({ requestId, ok: false, error: reason });
		}
		if (!notifyHost) return;
		try {
			post("realtime:request", { op: "close", sessionId });
		} catch {
			// A detached document still needs to release its other sessions.
		}
	}

	function request(
		requestId: string,
		sessionId: string,
		body: OpenRequest | WriteRequest,
	): Promise<string | undefined> {
		if (pending.size >= MAX_WIDGET_REALTIME_IN_FLIGHT)
			return Promise.reject(new WidgetRealtimeError("busy"));
		return new Promise((resolve, reject) => {
			const timer = setTimeout(
				() => settle({ requestId, ok: false, error: "timeout" }),
				WIDGET_REALTIME_TIMEOUT_MS,
			);
			pending.set(requestId, { sessionId, resolve, reject, timer });
			try {
				post("realtime:request", { requestId, ...body });
			} catch {
				settle({ requestId, ok: false, error: "failed" });
			}
		});
	}

	async function open(body: OpenRequest, listen: Session["listen"]) {
		if (disposed) throw new WidgetRealtimeError("disposed");
		if (!granted(capabilities(), body))
			throw new WidgetRealtimeError("not-granted");
		if (!isWidgetRealtimeName(body.name) || typeof listen !== "function")
			throw new WidgetRealtimeError("invalid");
		if (sessions.size >= MAX_WIDGET_REALTIME_SESSIONS)
			throw new WidgetRealtimeError("busy");
		const sessionId = `rt-${++sequence}`;
		sessions.set(sessionId, { request: body, listen });
		try {
			const peerId = await request(sessionId, sessionId, body);
			if (!sessions.has(sessionId)) throw new WidgetRealtimeError("closed");
			return { sessionId, peerId };
		} catch (error) {
			close(sessionId, "closed");
			throw error;
		}
	}

	async function write(
		sessionId: string,
		op: WriteRequest["op"],
		data: unknown,
		peerId?: string,
	) {
		if (disposed) throw new WidgetRealtimeError("disposed");
		const session = sessions.get(sessionId);
		if (!session) throw new WidgetRealtimeError("closed");
		if (
			!granted(capabilities(), session.request) ||
			(session.request.op === "subscribe" && !session.request.publish)
		)
			throw new WidgetRealtimeError("not-granted");
		const json = encodeData(
			data,
			op === "presence" ? MAX_WIDGET_PRESENCE_BYTES : MAX_WIDGET_REALTIME_BYTES,
		);
		const id = `rt-${++sequence}`;
		if (op === "send") {
			if (!isWidgetPeerId(peerId)) throw new WidgetRealtimeError("invalid");
			await request(id, sessionId, { op, sessionId, peerId, json });
		} else {
			await request(id, sessionId, { op, sessionId, json });
		}
	}

	const realtime: WidgetRealtime = {
		async subscribe(name, listen, options) {
			const { sessionId } = await open(
				{ op: "subscribe", name, publish: options?.publish === true },
				listen as Session["listen"],
			);
			return {
				publish: (data) => write(sessionId, "publish", data),
				close: () => close(sessionId, "closed"),
			};
		},
		async join(name, listen) {
			const { sessionId, peerId } = await open(
				{ op: "join", name },
				listen as Session["listen"],
			);
			if (!isWidgetPeerId(peerId)) {
				close(sessionId, "failed");
				throw new WidgetRealtimeError("failed");
			}
			return {
				peerId,
				send: (id, data) => write(sessionId, "send", data, id),
				broadcast: (data) => write(sessionId, "broadcast", data),
				setPresence: (data) => write(sessionId, "presence", data),
				close: () => close(sessionId, "closed"),
			};
		},
	};

	return {
		realtime,
		handle(envelope: FlwEnvelope) {
			if (disposed || !envelope.payload || typeof envelope.payload !== "object")
				return;
			if (envelope.type === "capabilities:update") {
				const next = envelope.payload as InitCapabilities;
				for (const [id, session] of sessions) {
					if (!granted(next, session.request)) close(id, "not-granted");
				}
			} else if (envelope.type === "realtime:result") {
				settle(envelope.payload as RealtimeResultPayload);
			} else if (envelope.type === "realtime:event") {
				const { sessionId, event } = envelope.payload as RealtimeEventPayload;
				const session = sessions.get(sessionId);
				if (!session || !event || typeof event.type !== "string") return;
				if (event.type === "closed") close(sessionId, "closed", false);
				session.listen(event);
			}
		},
		reset() {
			for (const id of sessions.keys()) close(id, "closed", false);
		},
		dispose() {
			disposed = true;
			for (const id of sessions.keys()) close(id, "disposed");
		},
	};
}
