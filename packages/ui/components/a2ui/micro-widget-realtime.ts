import {
	type FlwEnvelope,
	type InitCapabilities,
	MAX_WIDGET_PRESENCE_BYTES,
	MAX_WIDGET_REALTIME_BYTES,
	MAX_WIDGET_REALTIME_IN_FLIGHT,
	MAX_WIDGET_REALTIME_SESSIONS,
	type RealtimeEventPayload,
	type RealtimeRequestPayload,
	type RealtimeResultPayload,
	WIDGET_REALTIME_TIMEOUT_MS,
	type WidgetRealtimeErrorCode,
	isWidgetPeerId,
	isWidgetRealtimeName,
} from "@flow-like/widget-sdk";
import type {
	WidgetRealtimeHandle,
	openWidgetRealtime,
} from "../../lib/realtime/app-realtime";
import type { IBackendState } from "../../state/backend-state";
import { TokenBucket } from "./micro-widget-host";
import type { MicroWidgetFrameMount } from "./use-micro-widget-grant";

type Open = typeof openWidgetRealtime;
type Scope = Omit<Parameters<Open>[0], "name" | "kind" | "publish">;
type Capabilities = Pick<
	InitCapabilities,
	"realtime" | "realtimePublish" | "realtimePeers"
>;
type Request = Exclude<RealtimeRequestPayload, { op: "close" }>;
type Event = RealtimeEventPayload["event"];
type Session = {
	kind: "channel" | "room";
	publish: boolean;
	controller: AbortController;
	handle?: WidgetRealtimeHandle;
};

export function widgetRealtimeScope(
	backend: IBackendState,
	frame: MicroWidgetFrameMount | null,
	appId: string | null | undefined,
	accountId: string | undefined,
	active: boolean,
): Scope | undefined {
	if (
		!active ||
		!appId ||
		!accountId ||
		frame?.kind !== "grant" ||
		!frame.grant ||
		!frame.packageVersion ||
		!frame.bundleHash ||
		!/^[a-f0-9]{64}$/.test(frame.bundleHash) ||
		(!frame.policy.realtime && !frame.policy.realtimePeers)
	)
		return;
	try {
		if (typeof backend.registryState?.appRealtime !== "function") return;
	} catch {
		// Read-only hosts can reject registry access altogether.
		return;
	}
	// The server checks the installed bundle hash against the published package version.
	return {
		backend,
		appId,
		accountId,
		packageId: frame.packageId,
		packageVersion: frame.packageVersion,
		bundleHash: frame.bundleHash,
		widgetId: frame.widgetId,
	};
}

const ID = /^[a-zA-Z0-9_-]{1,128}$/;
const validId = (id: unknown): id is string =>
	typeof id === "string" && ID.test(id);
function record(value: unknown): value is Record<string, unknown> {
	return !!value && typeof value === "object" && !Array.isArray(value);
}

function validRequest(value: Record<string, unknown>): value is Request {
	if (!validId(value.requestId)) return false;
	const size = Object.keys(value).length;
	switch (value.op) {
		case "subscribe":
			return (
				size === 4 &&
				isWidgetRealtimeName(value.name) &&
				typeof value.publish === "boolean"
			);
		case "join":
			return size === 3 && isWidgetRealtimeName(value.name);
		case "send":
			return (
				size === 5 &&
				validId(value.sessionId) &&
				isWidgetPeerId(value.peerId) &&
				typeof value.json === "string"
			);
		case "presence":
		case "broadcast":
		case "publish":
			return (
				size === 4 && validId(value.sessionId) && typeof value.json === "string"
			);
		default:
			return false;
	}
}

// Only the public event fields cross the iframe boundary. Credentials and transport errors stay in the host.
function publicEvent(
	kind: Session["kind"],
	type: string,
	value: unknown,
): Event | undefined {
	if (!record(value)) return;
	if (type === "closed") return { type, reason: "closed" };
	if (kind === "room") {
		if (!isWidgetPeerId(value.peerId)) return;
		if (type === "joined" || type === "left")
			return { type, peerId: value.peerId };
		if (type === "presence" || type === "message")
			return { type, peerId: value.peerId, data: value.data };
	} else {
		if (type === "reset") return { type };
		const { id, sender, timestamp, data } = value;
		if (
			type === "message" &&
			typeof id === "string" &&
			typeof timestamp === "number" &&
			record(sender) &&
			(sender.type === "widget" || sender.type === "workflow") &&
			typeof sender.id === "string"
		)
			return {
				type,
				id,
				timestamp,
				sender: { type: sender.type, id: sender.id },
				data,
			};
	}
}

export function createMicroWidgetRealtime(options: {
	scope?: Scope;
	capabilities: Capabilities;
	open: Open;
	result: (reply: RealtimeResultPayload) => void;
	event: (payload: RealtimeEventPayload) => void;
}) {
	const sessions = new Map<string, Session>();
	let inFlight = new Set<string>();
	const requests = new TokenBucket(60, 60);
	const opens = new TokenBucket(MAX_WIDGET_REALTIME_SESSIONS, 1);
	let disposed = false;

	function close(sessionId: string, notify = false) {
		const session = sessions.get(sessionId);
		if (!session) return;
		sessions.delete(sessionId);
		session.controller.abort();
		session.handle?.close();
		if (notify)
			options.event({ sessionId, event: { type: "closed", reason: "closed" } });
	}

	function fail(requestId: string, error: WidgetRealtimeErrorCode) {
		options.result({ requestId, ok: false, error });
	}

	async function open(request: Extract<Request, { op: "subscribe" | "join" }>) {
		const { requestId, name } = request;
		const { scope, capabilities } = options;
		const publish = request.op === "subscribe" && request.publish;
		const kind = request.op === "join" ? "room" : "channel";
		if (
			!scope ||
			(kind === "room"
				? !capabilities.realtimePeers
				: !capabilities.realtime) ||
			(publish && !capabilities.realtimePublish)
		)
			return fail(requestId, "not-granted");
		if (
			sessions.has(requestId) ||
			sessions.size >= MAX_WIDGET_REALTIME_SESSIONS ||
			!opens.tryTake()
		)
			return fail(requestId, "busy");
		const controller = new AbortController();
		const session: Session = { kind, publish, controller };
		sessions.set(requestId, session);
		const timer = setTimeout(() => {
			if (sessions.get(requestId) !== session) return;
			close(requestId);
			fail(requestId, "timeout");
		}, WIDGET_REALTIME_TIMEOUT_MS);
		const clearDeadline = () => clearTimeout(timer);
		controller.signal.addEventListener("abort", clearDeadline, { once: true });
		try {
			const handle = await options.open(
				{ ...scope, kind, name, publish },
				(type, data) => {
					if (sessions.get(requestId) !== session) return;
					const event = publicEvent(kind, type, data);
					if (!event) return;
					if (event.type === "closed") close(requestId);
					options.event({ sessionId: requestId, event });
				},
				controller.signal,
			);
			if (controller.signal.aborted) {
				handle.close();
				return;
			}
			session.handle = handle;
			if (kind === "room" && !isWidgetPeerId(handle.peerId)) throw new Error();
			options.result({
				requestId,
				ok: true,
				...(kind === "room" ? { peerId: handle.peerId } : {}),
			});
		} catch {
			if (controller.signal.aborted) return;
			close(requestId);
			fail(requestId, "failed");
		} finally {
			controller.signal.removeEventListener("abort", clearDeadline);
			clearDeadline();
		}
	}

	async function write(request: Extract<Request, { json: string }>) {
		const { sessionId, requestId, op, json } = request;
		const session = sessions.get(sessionId);
		const handle = session?.handle;
		if (!session || !handle) return fail(requestId, "closed");
		if (op === "publish" ? !session.publish : session.kind !== "room")
			return fail(requestId, "not-granted");
		const limit =
			op === "presence" ? MAX_WIDGET_PRESENCE_BYTES : MAX_WIDGET_REALTIME_BYTES;
		if (json.length > limit || new TextEncoder().encode(json).length > limit)
			return fail(requestId, "too-large");
		let data: unknown;
		try {
			data = JSON.parse(json, (_key, value) => {
				if (typeof value === "number" && !Number.isFinite(value))
					throw new Error();
				return value;
			});
		} catch {
			return fail(requestId, "invalid");
		}
		try {
			if (op === "publish" && handle.publish) await handle.publish(data);
			else if (op === "send" && handle.send) handle.send(request.peerId, data);
			else if (op === "broadcast" && handle.broadcast) handle.broadcast(data);
			else if (op === "presence" && handle.setPresence)
				handle.setPresence(data);
			else return fail(requestId, "not-granted");
			if (sessions.get(sessionId) === session)
				options.result({ requestId, ok: true });
		} catch {
			if (sessions.get(sessionId) === session) fail(requestId, "failed");
		}
	}

	return {
		handle(envelope: FlwEnvelope) {
			if (disposed || envelope.type !== "realtime:request") return;
			const value: unknown = envelope.payload;
			if (!record(value)) return;
			if (value.op === "close") {
				if (validId(value.sessionId) && Object.keys(value).length === 2)
					close(value.sessionId);
				return;
			}
			const { requestId } = value;
			if (!validId(requestId) || inFlight.has(requestId)) return;
			if (inFlight.size >= MAX_WIDGET_REALTIME_IN_FLIGHT || !requests.tryTake())
				return fail(requestId, "busy");
			if (!validRequest(value)) return fail(requestId, "invalid");
			const pending = inFlight;
			pending.add(requestId);
			const task =
				value.op === "subscribe" || value.op === "join"
					? open(value)
					: write(value);
			void task.finally(() => pending.delete(requestId));
		},
		reset() {
			for (const id of sessions.keys()) close(id);
			inFlight = new Set();
		},
		dispose() {
			disposed = true;
			for (const id of sessions.keys()) close(id, true);
		},
	};
}
