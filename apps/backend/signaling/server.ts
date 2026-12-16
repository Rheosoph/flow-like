#!/usr/bin/env bun
import { randomUUID } from "node:crypto";
import { type ServerWebSocket, serve } from "bun";
import { type AppRoomPeer, peerInbox, relayAppSignal } from "./app-room";
import {
	REALTIME_PROTOCOL,
	type RealtimeAuthorization,
	createRealtimeAuthenticator,
	parseRealtimeAuthConfig,
} from "./auth";
import {
	type DeviceTransportAdmission,
	createDeviceAuthenticator,
	validateDeviceRenewal,
} from "./device-auth";
import {
	DEVICE_SIGNALING_PROTOCOL,
	DEVICE_TOPIC_PREFIX,
	type DeviceFanout,
	MAX_DEVICE_FRAME_BYTES,
	type RelayedDeviceFrame,
	deviceInbox,
	parseDeviceFanout,
	relayDeviceFrame,
	replicaIdentifier,
} from "./device-frames";
import {
	CONTROLLER_OUTBOX_LIMITS,
	ConnectionRateLimiter,
	ConnectionSlots,
	DEVICE_OUTBOX_LIMITS,
	DiscardCounter,
	FrameBudgets,
	ManagementOutbox,
	PendingByteBudget,
	SenderShares,
	TUNNEL_CONTROLLER_OUTBOX_LIMITS,
	TUNNEL_DEVICE_OUTBOX_LIMITS,
	connectionSlotsFor,
	managementFrameBudgets,
	soleAccount,
	tunnelFrameBudgets,
} from "./limits";
import {
	type SignalRedisClient,
	attachRedisLifecycleLogging,
	closeSignalRedisClient,
	createSignalRedisClient,
	fanoutIsHealthy,
	parseFanoutConfig,
} from "./redis";

// -------------------- Config --------------------
const PORT = Number(process.env.PORT || 4444);
const FANOUT = parseFanoutConfig();
const REDIS_CONFIG = FANOUT.mode === "redis" ? FANOUT.redis : null;
const CHANNEL = process.env.SIGNAL_CHANNEL || "signal:publish";
const DEVICE_CHANNEL = `${CHANNEL}:device-management:v1`;
const PRESENCE_PREFIX = "topic:presence:";
const NODE_ID = replicaIdentifier(process.env.NODE_ID, randomUUID);
const AUTH_CONFIG = parseRealtimeAuthConfig();
const authorizeUpgrade = await createRealtimeAuthenticator(AUTH_CONFIG);
const authorizeDeviceUpgrade = await createDeviceAuthenticator(AUTH_CONFIG);

const MAX_MSG_BYTES = 64 * 1024;
const MAX_TOPICS_AUTHENTICATED = 1;
const MAX_TOPICS_INSECURE_LOCAL_DEV = 8;
const LOCAL_TOPIC_PATTERN = /^[A-Za-z0-9:_-]{1,257}$/;

function parseConnectionsPerSubject(raw: string | undefined): number {
	if (raw === undefined || raw.trim() === "") return 16;
	const value = Number(raw.trim());
	if (!Number.isSafeInteger(value) || value < 1 || value > 10_000) {
		throw new Error(
			"REALTIME_MAX_CONNECTIONS_PER_SUB must be an integer between 1 and 10000",
		);
	}
	return value;
}

const MAX_CONNECTIONS_PER_SUB = parseConnectionsPerSubject(
	process.env.REALTIME_MAX_CONNECTIONS_PER_SUB,
);
const connectionSlots = new ConnectionSlots();

// -------------------- Redis ---------------------
// In `local` fan-out mode no client is constructed, so nothing is dialled.
const pub = REDIS_CONFIG
	? createSignalRedisClient(REDIS_CONFIG, "publisher")
	: null;
const sync = REDIS_CONFIG
	? createSignalRedisClient(REDIS_CONFIG, "presence")
	: null;
if (pub) attachRedisLifecycleLogging(pub, "publisher");
if (sync) attachRedisLifecycleLogging(sync, "presence");
if (!REDIS_CONFIG && process.env.REDIS_URL?.trim()) {
	console.warn(
		"[Fanout] REALTIME_FANOUT_MODE=local ignores REDIS_URL; messages reach this replica's sockets only",
	);
}

// Per-node heartbeat channel: pub sends a ping every HB_INTERVAL_MS;
// sub listens and updates lastHbAck. If the ack goes stale the sub connection
// has silently dropped and we recreate it.
const HB_CHANNEL = `signal:hb:${NODE_ID}`;
const HB_INTERVAL_MS = 10_000; // publish heartbeat every 10 s
const HB_TIMEOUT_MS = 30_000; // reconnect if ack is older than 30 s

let subClient: SignalRedisClient | null = null;
let subStopped = false;
let subConnecting = false;
let subGeneration = 0;
let lastHbAck = 0;

const SUB_ATTEMPT_TIMEOUT_MS = 30_000;

function withDeadline<T>(
	promise: Promise<T>,
	ms: number,
	label: string,
): Promise<T> {
	return new Promise<T>((resolve, reject) => {
		const timer = setTimeout(
			() => reject(new Error(`${label} timed out after ${ms}ms`)),
			ms,
		);
		promise.then(
			(value) => {
				clearTimeout(timer);
				resolve(value);
			},
			(error) => {
				clearTimeout(timer);
				reject(error);
			},
		);
	});
}

async function discardSubClient(client: SignalRedisClient | null) {
	try {
		await closeSignalRedisClient(client);
	} catch {}
}

function onSubMessage(raw: string, ch: string) {
	if (ch === HB_CHANNEL) {
		lastHbAck = Date.now();
		return;
	}
	if (ch === DEVICE_CHANNEL) {
		let relayed: ReturnType<typeof parseDeviceFanout>;
		try {
			relayed = parseDeviceFanout(raw);
		} catch {
			// Opaque frames and their credentials never enter diagnostics.
			discardedFrames.add("invalid-fanout-envelope");
			return;
		}
		if (relayed.origin !== NODE_ID && fanoutIsReady())
			deliverManagementFrame(
				relayed.topic,
				JSON.stringify(relayed.frame),
				`participant:${relayed.frame.from}`,
				null,
				relayed.frame.channel === "tunnel",
			);
		return;
	}
	try {
		const message = JSON.parse(raw);
		if (
			message?.type === "publish" &&
			message.topic &&
			typeof message.topic === "string" &&
			!message.topic.startsWith(DEVICE_TOPIC_PREFIX) &&
			message._origin !== NODE_ID
		) {
			server.publish(message.topic, JSON.stringify(message));
		}
	} catch (err) {
		console.error("[Redis] Failed to process message:", (err as Error).message);
	}
}

async function connectSub(attempt = 0): Promise<void> {
	if (!REDIS_CONFIG || subStopped || subConnecting) return;
	subConnecting = true;
	const generation = ++subGeneration;
	const previous = subClient;
	subClient = null;
	if (previous) await discardSubClient(previous);

	const candidate = createSignalRedisClient(REDIS_CONFIG, "subscriber");
	attachRedisLifecycleLogging(candidate, "subscriber");
	// node-redis retries connect() internally without bound, so an attempt can
	// settle minutes late during a slow Redis recovery. The deadline bounds the
	// attempt; a candidate that settles after it is discarded, never assigned.
	const attemptSettled = (async () => {
		await candidate.connect();
		await candidate.subscribe(
			[CHANNEL, HB_CHANNEL, DEVICE_CHANNEL],
			onSubMessage,
		);
	})();
	try {
		await withDeadline(
			attemptSettled,
			SUB_ATTEMPT_TIMEOUT_MS,
			"[Redis] Subscriber connect",
		);
	} catch (err) {
		console.error(
			`[Redis] Subscriber connect failed (attempt ${attempt}):`,
			(err as Error).message,
		);
		void discardSubClient(candidate);
		attemptSettled.then(
			() => void discardSubClient(candidate),
			() => void discardSubClient(candidate),
		);
		if (subStopped) {
			subConnecting = false;
			return;
		}
		const delay = Math.min(200 * 2 ** attempt, 30_000);
		setTimeout(() => {
			subConnecting = false;
			connectSub(attempt + 1);
		}, delay);
		return;
	}
	if (generation !== subGeneration || subStopped) {
		await discardSubClient(candidate);
		subConnecting = false;
		return;
	}
	if (subClient) await discardSubClient(subClient);
	subClient = candidate;
	lastHbAck = Date.now(); // treat fresh connect as a received ack
	if (attempt > 0)
		console.log(`[Redis] Subscriber reconnected (attempt ${attempt})`);
	subConnecting = false;
}

// Publish heartbeat to our private channel so the sub can prove it's alive.
// Also refresh presence TTLs so quiet rooms don't expire while subscribers are connected.
if (pub) {
	setInterval(async () => {
		if (subStopped) return;
		try {
			await pub.publish(HB_CHANNEL, "1");
		} catch (err) {
			console.warn("[Redis] Heartbeat publish failed:", (err as Error).message);
		}
		// Refresh every active topic's presence TTL before it expires (TTL is PRESENCE_TTL_S).
		for (const topic of topicsLocal.keys()) {
			updateTopicPresence(topic);
		}
	}, HB_INTERVAL_MS);

	// Watcher: if the ack is stale the sub TCP connection has silently dropped.
	// connectSub owns its own deadline and retry loop, so the watcher never
	// resets subConnecting — it only starts a new attempt when none is running.
	setInterval(() => {
		if (subStopped || subConnecting) return;
		if (
			!subClient ||
			(lastHbAck > 0 && Date.now() - lastHbAck > HB_TIMEOUT_MS)
		) {
			console.warn("[Redis] Subscriber heartbeat timeout — reconnecting…");
			connectSub();
		}
	}, HB_INTERVAL_MS);
}

async function initializeFanout() {
	if (!pub || !sync) return;
	await Promise.all([pub.connect(), sync.connect()]);
	await Promise.all([pub.ping(), sync.ping()]);
	await connectSub(); // initial connect — errors are retried automatically
}

function fanoutIsReady(): boolean {
	return fanoutIsHealthy({
		mode: FANOUT.mode,
		publisherReady: pub?.isReady === true,
		presenceReady: sync?.isReady === true,
		subscriberReady: subClient?.isReady === true,
		heartbeatAckMs: lastHbAck,
	});
}

// -------------------- Presence helpers ----------
const topicsLocal = new Map<string, number>(); // local counts per topic

async function getGlobalSubscriberCount(topic: string): Promise<number> {
	if (!sync) return server.subscriberCount(topic);
	try {
		const key = PRESENCE_PREFIX + topic;
		const counts = await sync.hVals(key);
		return (counts || []).reduce((sum, c) => sum + Number(c || 0), 0);
	} catch {
		return 0;
	}
}

const PRESENCE_TTL_S = 90; // seconds; heartbeat refreshes every HB_INTERVAL_MS (~10s)

async function updateTopicPresence(topic: string) {
	if (!sync) return;
	try {
		const key = PRESENCE_PREFIX + topic;
		const localCount = topicsLocal.get(topic) || 0;
		if (localCount > 0) {
			await sync.hSet(key, NODE_ID, String(localCount));
			await sync.expire(key, PRESENCE_TTL_S);
		} else {
			await sync.hDel(key, NODE_ID);
		}
	} catch (err) {
		console.error("[Presence] Update failed:", (err as Error).message);
	}
}

function inc(topic: string, delta: 1 | -1) {
	const next = Math.max(0, (topicsLocal.get(topic) || 0) + delta);
	if (next === 0) topicsLocal.delete(topic);
	else topicsLocal.set(topic, next);
	// fire & forget
	updateTopicPresence(topic);
}

// -------------------- WebSocket server ----------
type WSData = {
	appPeer?: AppRoomPeer;
	management: DeviceTransportAdmission | null;
	outbox: ManagementOutbox | null;
	tunnelOutbox: ManagementOutbox | null;
	tunnelDelivery: ManagementOutbox | null;
	origin: string | null;
	renewing: boolean;
	senderShares: SenderShares | null;
	subscribed: Set<string>;
	allowedTopic: string | null;
	slots: string[];
	insecureLocalDev: boolean;
	expiresAtMs: number | null;
	expiryTimer: ReturnType<typeof setTimeout> | null;
	rateLimiter: ConnectionRateLimiter;
};
type Socket = ServerWebSocket<WSData>;
const managementSockets = new Set<Socket>();
const managementInboxes = new Map<string, Set<Socket>>();
const deviceSockets = new Map<string, Socket>();
const frameBudgets = new FrameBudgets();
const tunnelPending = new PendingByteBudget(128 * 1024 * 1024);
const discardedFrames = new DiscardCounter();
const MAX_MANAGEMENT_CONNECTIONS = 2_000;
// Kept below the transport's close-on-backpressure limit so a congested device
// socket is never closed; the frame that would overflow it is refused instead.
const MANAGEMENT_SEND_BUFFER_BYTES = 512 * 1024;
const TUNNEL_SEND_BUFFER_BYTES = 256 * 1024;

function closeForPolicy(ws: { close(code?: number, reason?: string): void }) {
	ws.close(1008, "Policy violation");
}

function topicIsAuthorized(data: WSData, topic: unknown): topic is string {
	if (typeof topic !== "string" || topic.startsWith(DEVICE_TOPIC_PREFIX))
		return false;
	if (data.allowedTopic !== null) return topic === data.allowedTopic;
	return (
		data.insecureLocalDev &&
		!topic.startsWith("app-room:") &&
		LOCAL_TOPIC_PATTERN.test(topic)
	);
}

function noStoreResponse(body: string, status: number, extraHeaders = {}) {
	return new Response(body, {
		status,
		headers: {
			"Cache-Control": "no-store",
			"Content-Type": "text/plain; charset=utf-8",
			...extraHeaders,
		},
	});
}

/** Only this replica's controller sockets reveal a participant's account. */
function targetAccount(
	admission: DeviceTransportAdmission,
	target: string,
): string | null {
	if (admission.role !== "device") return null;
	const inbox = deviceInbox({
		...admission,
		role: "controller",
		participantId: target,
	});
	return soleAccount(
		Array.from(
			managementInboxes.get(inbox) ?? [],
			(socket) => socket.data.management?.subject,
		),
	);
}

/**
 * Local delivery. A congested device keeps its socket and the frame is refused;
 * its sender is closed only when it is among those filling the device's buffer.
 */
function deliverManagementFrame(
	topic: string,
	text: string,
	contributor: string,
	sender: Socket | null,
	tunnel = false,
) {
	for (const recipient of managementInboxes.get(topic) ?? []) {
		if (
			tunnel &&
			recipient.data.tunnelDelivery?.enqueue({
				target: "socket",
				bytes: text.length,
				deliver: async () => {
					if (!managementSockets.has(recipient)) return;
					// A failed send is detected by the peer's authenticated sequence or
					// heartbeat. Never replay encrypted frames after reconnect.
					if (recipient.send(text) === 0)
						discardedFrames.add("tunnel-send-failed");
					recipient.data.senderShares?.add(contributor, text.length);
				},
			})
		)
			continue;
		if (tunnel) {
			discardedFrames.add("tunnel-recipient-full");
			if (recipient.data.management?.role === "controller")
				recipient.close(1013, "Tunnel transport is congested");
			else if (sender?.data.management?.role === "controller")
				sender.close(1013, "Tunnel transport is congested");
			continue;
		}
		if (
			recipient.getBufferedAmount() + text.length <=
			MANAGEMENT_SEND_BUFFER_BYTES
		) {
			recipient.send(text);
			recipient.data.senderShares?.add(contributor, text.length);
			continue;
		}
		if (recipient.data.management?.role === "device") {
			const flooding =
				sender?.data.management?.role === "controller" &&
				recipient.data.senderShares?.isTopContributor(contributor) === true;
			discardedFrames.add(
				flooding ? "device-congested-sender-closed" : "device-congested",
			);
			if (flooding) sender?.close(1013, "Device transport is congested");
		} else {
			discardedFrames.add("controller-congested");
			recipient.close(1013, "Management transport is congested");
		}
	}
}

async function relayManagementFrame(
	ws: Socket,
	routed: { topic: string; frame: RelayedDeviceFrame },
	text: string,
) {
	const admission = ws.data.management;
	if (!admission) return;
	try {
		if (
			!managementSockets.has(ws) ||
			Date.now() >= (ws.data.management?.expiresAtMs ?? 0)
		) {
			closeForPolicy(ws);
			return;
		}
		// No delivery acknowledgement or server replay. Endpoints correlate
		// encrypted requests and establish fresh sessions after reconnect.
		if (pub) {
			const envelope: DeviceFanout = {
				type: "device-frame",
				device_id: admission.deviceId,
				device_auth_epoch: admission.deviceAuthEpoch,
				expires_at_ms: Math.min(admission.expiresAtMs, Date.now() + 10_000),
				_origin: NODE_ID,
				frame: routed.frame,
			};
			await withDeadline(
				pub.publish(DEVICE_CHANNEL, JSON.stringify(envelope)),
				3_000,
				"Device signaling fanout",
			);
		}
		// Reauthorization can replace the lease while Redis is publishing.
		if (
			!managementSockets.has(ws) ||
			Date.now() >= (ws.data.management?.expiresAtMs ?? 0)
		) {
			closeForPolicy(ws);
			return;
		}
		if (!fanoutIsReady()) {
			ws.close(1013, "Signaling temporarily unavailable");
			return;
		}
		deliverManagementFrame(
			routed.topic,
			text,
			`account:${admission.subject}`,
			ws,
			routed.frame.channel === "tunnel",
		);
	} catch {
		ws.close(1013, "Signaling temporarily unavailable");
	}
}

/** A device renewing its socket replaces the old one, so it is admitted at capacity. */
function hasManagementCapacity(admission: DeviceTransportAdmission): boolean {
	return (
		managementSockets.size < MAX_MANAGEMENT_CONNECTIONS ||
		(admission.role === "device" && deviceSockets.has(deviceInbox(admission)))
	);
}

function openManagement(ws: Socket, admission: DeviceTransportAdmission) {
	managementSockets.add(ws);
	const inbox = deviceInbox(admission);
	const members = managementInboxes.get(inbox) ?? new Set<Socket>();
	members.add(ws);
	managementInboxes.set(inbox, members);
	ws.data.subscribed.add(inbox);
	ws.data.outbox = new ManagementOutbox(
		(frame, now) =>
			frameBudgets.reserve(
				managementFrameBudgets(
					admission,
					frame.target,
					targetAccount(admission, frame.target),
				),
				frame.bytes,
				now,
			),
		admission.role === "device"
			? DEVICE_OUTBOX_LIMITS
			: CONTROLLER_OUTBOX_LIMITS,
	);
	ws.data.tunnelOutbox = new ManagementOutbox(
		(frame, now) =>
			frameBudgets.reserve(
				tunnelFrameBudgets(
					admission,
					frame.target,
					targetAccount(admission, frame.target),
				),
				frame.bytes,
				now,
			),
		admission.role === "device"
			? TUNNEL_DEVICE_OUTBOX_LIMITS
			: TUNNEL_CONTROLLER_OUTBOX_LIMITS,
		undefined,
		undefined,
		tunnelPending,
	);
	ws.data.tunnelDelivery = new ManagementOutbox(
		(frame) =>
			ws.getBufferedAmount() + frame.bytes <= TUNNEL_SEND_BUFFER_BYTES ? 0 : 10,
		TUNNEL_CONTROLLER_OUTBOX_LIMITS,
		undefined,
		undefined,
		tunnelPending,
	);
	if (admission.role === "device") {
		ws.data.senderShares = new SenderShares();
		const replaced = deviceSockets.get(inbox);
		deviceSockets.set(inbox, ws);
		replaced?.close(4000, "Replaced by a newer device connection");
	}
}

function closeManagement(ws: Socket) {
	managementSockets.delete(ws);
	ws.data.outbox?.close();
	ws.data.tunnelOutbox?.close();
	ws.data.tunnelDelivery?.close();
	for (const inbox of ws.data.subscribed) {
		const members = managementInboxes.get(inbox);
		members?.delete(ws);
		if (members?.size === 0) managementInboxes.delete(inbox);
		if (deviceSockets.get(inbox) === ws) deviceSockets.delete(inbox);
	}
}

const server = serve<WSData>({
	port: PORT,
	hostname: process.env.SIGNAL_HOST || undefined,
	development: false,
	reusePort: true,

	async fetch(req, s) {
		let pathname: string;
		try {
			pathname = new URL(req.url).pathname;
		} catch {
			return new Response("Bad Request", { status: 400 });
		}
		// Liveness only: a Redis outage must degrade fan-out, not restart the
		// process and kill live sockets. Readiness gating lives on /ready.
		if (pathname === "/health") {
			return noStoreResponse("okay", 200);
		}
		if (pathname === "/ready") {
			const ready = fanoutIsReady();
			return noStoreResponse(
				ready ? "okay" : "redis unavailable",
				ready ? 200 : 503,
			);
		}
		if (
			pathname === "/ws/devices" ||
			pathname === "/" ||
			pathname === "/ws" ||
			pathname === "/ws/" ||
			/^\/ws\/session\/[A-Za-z0-9_-]{32}$/.test(pathname)
		) {
			if (!fanoutIsReady()) {
				return noStoreResponse("Service Unavailable", 503, {
					"Retry-After": "5",
				});
			}
			const deviceRoute = pathname === "/ws/devices";
			let management: DeviceTransportAdmission | null = null;
			let authorization: RealtimeAuthorization;
			try {
				if (deviceRoute) {
					if (new URL(req.url).search)
						return noStoreResponse("Service Unavailable", 503, {
							"Retry-After": "5",
						});
					management = await authorizeDeviceUpgrade(
						req.headers.get("origin"),
						req.headers.get("sec-websocket-protocol"),
					);
					if (!hasManagementCapacity(management))
						return noStoreResponse("Service Unavailable", 503, {
							"Retry-After": "5",
						});
					authorization = {
						allowedTopic: null,
						subject: `device-signaling:${management.deviceId}:${management.role}:${management.subject}`,
						insecureLocalDev: false,
						expiresAtMs: management.expiresAtMs,
					};
				} else
					authorization = await authorizeUpgrade(
						req.headers.get("origin"),
						req.headers.get("sec-websocket-protocol"),
					);
			} catch {
				return noStoreResponse("Unauthorized", 401);
			}

			const slots = connectionSlotsFor(
				authorization.subject,
				MAX_CONNECTIONS_PER_SUB,
				management,
			);
			if (!connectionSlots.acquire(slots)) {
				return noStoreResponse("Too Many Requests", 429, {
					"Retry-After": "5",
				});
			}
			const slotKeys = slots.map(([key]) => key);

			const ok = s.upgrade(req, {
				data: {
					management,
					outbox: null,
					tunnelOutbox: null,
					tunnelDelivery: null,
					origin: req.headers.get("origin"),
					renewing: false,
					senderShares: null,
					subscribed: new Set<string>(),
					allowedTopic: authorization.allowedTopic,
					appPeer: authorization.appPeer,
					slots: slotKeys,
					insecureLocalDev: authorization.insecureLocalDev,
					expiresAtMs: authorization.expiresAtMs,
					expiryTimer: null,
					rateLimiter: new ConnectionRateLimiter(),
				},
				headers: authorization.insecureLocalDev
					? undefined
					: {
							"Sec-WebSocket-Protocol": deviceRoute
								? DEVICE_SIGNALING_PROTOCOL
								: REALTIME_PROTOCOL,
						},
			});
			if (ok) return undefined;
			connectionSlots.release(slotKeys);
			return noStoreResponse("Upgrade failed", 426, { Upgrade: "websocket" });
		}
		return noStoreResponse("Not Found", 404);
	},

	websocket: {
		perMessageDeflate: false,
		idleTimeout: 60,
		maxPayloadLength: MAX_MSG_BYTES,
		backpressureLimit: 1024 * 1024,
		closeOnBackpressureLimit: true,

		open(ws) {
			if (ws.data.expiresAtMs !== null) {
				const remaining = ws.data.expiresAtMs - Date.now();
				if (remaining <= 0) {
					closeForPolicy(ws);
					return;
				}
				ws.data.expiryTimer = setTimeout(() => {
					closeForPolicy(ws);
				}, remaining);
			}
			if (ws.data.management) {
				if (!fanoutIsReady() || !hasManagementCapacity(ws.data.management)) {
					ws.close(1013, "Signaling temporarily unavailable");
					return;
				}
				openManagement(ws, ws.data.management);
				ws.send(
					JSON.stringify({
						type: "ready",
						participant_id: ws.data.management.participantId,
						role: ws.data.management.role,
						expires_at: ws.data.management.expiresAtMs / 1000,
					}),
				);
			}
		},

		async message(ws, data) {
			if (
				(typeof data === "string" ? data.length : (data as Buffer).byteLength) >
				MAX_MSG_BYTES
			) {
				ws.close(1009, "Message too large");
				return;
			}
			let msg: {
				type?: unknown;
				topics?: unknown;
				topic?: unknown;
				data?: unknown;
				token?: unknown;
			};
			try {
				msg = JSON.parse(
					typeof data === "string" ? data : Buffer.from(data).toString("utf8"),
				);
			} catch {
				ws.close(1007, "Invalid JSON");
				return;
			}
			if (!msg || typeof msg !== "object" || typeof msg.type !== "string") {
				closeForPolicy(ws);
				return;
			}
			if (ws.data.expiresAtMs !== null && Date.now() >= ws.data.expiresAtMs) {
				closeForPolicy(ws);
				return;
			}
			const management = ws.data.management;
			if (management) {
				if (msg.type === "reauthorize") {
					if (
						ws.data.renewing ||
						Object.keys(msg).length !== 2 ||
						typeof msg.token !== "string" ||
						msg.token.length > 4096 ||
						!ws.data.rateLimiter.consume(false)
					) {
						closeForPolicy(ws);
						return;
					}
					ws.data.renewing = true;
					try {
						const next = await authorizeDeviceUpgrade(
							ws.data.origin,
							`${DEVICE_SIGNALING_PROTOCOL}, flowlike.jwt.${msg.token}`,
						);
						validateDeviceRenewal(management, next);
						if (!managementSockets.has(ws)) return;
						if (next.role === "controller") {
							const tokenSlot = `device-signaling-token:${next.tokenId}`;
							if (!connectionSlots.acquire([[tokenSlot, 1]]))
								throw new Error("Renewal ticket already in use");
							const oldSlot = `device-signaling-token:${management.tokenId}`;
							connectionSlots.release([oldSlot]);
							ws.data.slots = ws.data.slots.map((slot) =>
								slot === oldSlot ? tokenSlot : slot,
							);
						}
						ws.data.management = next;
						ws.data.expiresAtMs = next.expiresAtMs;
						if (ws.data.expiryTimer) clearTimeout(ws.data.expiryTimer);
						ws.data.expiryTimer = setTimeout(
							() => closeForPolicy(ws),
							next.expiresAtMs - Date.now(),
						);
						ws.send(
							JSON.stringify({
								type: "reauthorized",
								expires_at: next.expiresAtMs / 1000,
							}),
						);
					} catch {
						closeForPolicy(ws);
					} finally {
						ws.data.renewing = false;
					}
					return;
				}
				const outbox = ws.data.outbox;
				if (!outbox || !fanoutIsReady()) {
					ws.close(1013, "Signaling temporarily unavailable");
					return;
				}
				if (msg.type === "ping" && Object.keys(msg).length === 1) {
					if (!ws.data.rateLimiter.consume(false)) {
						ws.close(1013, "Rate limit exceeded");
						return;
					}
					ws.send(JSON.stringify({ type: "pong" }));
					return;
				}
				if (
					(typeof data === "string"
						? Buffer.byteLength(data)
						: data.byteLength) > MAX_DEVICE_FRAME_BYTES
				) {
					ws.close(1009, "Management frame too large");
					return;
				}
				let routed: { topic: string; frame: RelayedDeviceFrame };
				try {
					routed = relayDeviceFrame(management, msg);
				} catch {
					closeForPolicy(ws);
					return;
				}
				const text = JSON.stringify(routed.frame);
				const selectedOutbox =
					routed.frame.channel === "tunnel" ? ws.data.tunnelOutbox : outbox;
				// Over-budget frames wait in order instead of closing the socket.
				if (
					!selectedOutbox?.enqueue({
						target: routed.frame.to,
						bytes: text.length,
						deliver: () => relayManagementFrame(ws, routed, text),
					})
				) {
					// A device socket carries every controller's session, so only
					// the flooded participant loses this frame.
					if (management.role === "device")
						discardedFrames.add("device-outbox-full");
					else ws.close(1013, "Too many pending frames");
				}
				return;
			}
			if (
				!ws.data.rateLimiter.consume(
					msg.type === "publish" || msg.type === "frame",
				)
			) {
				ws.close(1013, "Rate limit exceeded");
				return;
			}

			switch (msg.type) {
				case "subscribe": {
					if (!Array.isArray(msg.topics)) {
						closeForPolicy(ws);
						return;
					}
					const topics: unknown[] = msg.topics;
					const maximumTopics = ws.data.insecureLocalDev
						? MAX_TOPICS_INSECURE_LOCAL_DEV
						: MAX_TOPICS_AUTHENTICATED;
					if (
						topics.length > maximumTopics ||
						new Set(topics).size !== topics.length ||
						topics.some((topic) => !topicIsAuthorized(ws.data, topic)) ||
						new Set([...ws.data.subscribed, ...topics]).size > maximumTopics
					) {
						closeForPolicy(ws);
						return;
					}
					for (const t of topics) {
						if (typeof t !== "string") continue;
						if (!ws.data.subscribed.has(t)) {
							ws.subscribe(t);
							if (ws.data.appPeer)
								ws.subscribe(peerInbox(t, ws.data.appPeer.peerId));
							ws.data.subscribed.add(t);
							inc(t, 1);
						}
					}
					break;
				}
				case "unsubscribe": {
					if (
						!Array.isArray(msg.topics) ||
						msg.topics.some(
							(topic: unknown) => !topicIsAuthorized(ws.data, topic),
						)
					) {
						closeForPolicy(ws);
						return;
					}
					const topics: string[] = msg.topics;
					for (const t of topics) {
						if (ws.data.subscribed.delete(t)) {
							ws.unsubscribe?.(t); // present in recent Bun builds
							if (ws.data.appPeer)
								ws.unsubscribe(peerInbox(t, ws.data.appPeer.peerId));
							inc(t, -1);
						}
					}
					break;
				}
				case "publish": {
					const topic: unknown = msg.topic;
					if (
						!topicIsAuthorized(ws.data, topic) ||
						!ws.data.subscribed.has(topic)
					) {
						closeForPolicy(ws);
						return;
					}
					try {
						const relay = ws.data.appPeer
							? relayAppSignal(ws.data.appPeer, msg.data)
							: {
									topic,
									data: msg.data,
									clients: await getGlobalSubscriberCount(topic),
								};
						if (!relay) {
							closeForPolicy(ws);
							return;
						}
						const outbound = JSON.stringify({
							type: "publish",
							...relay,
							_origin: NODE_ID,
						});
						ws.publish(relay.topic, outbound);

						// fan out to other nodes via Redis
						if (pub) await pub.publish(CHANNEL, outbound);
					} catch (err) {
						console.error("[Publish] Error:", (err as Error).message);
					}
					break;
				}
				case "ping": {
					ws.send(JSON.stringify({ type: "pong" }));
					break;
				}
				default:
					closeForPolicy(ws);
					return;
			}
		},

		close(ws) {
			if (ws.data.expiryTimer !== null) clearTimeout(ws.data.expiryTimer);
			connectionSlots.release(ws.data.slots);
			if (ws.data.management) closeManagement(ws);
			else for (const t of ws.data.subscribed) inc(t, -1);
			ws.data.subscribed.clear();
		},
	},
});

// Fail over transport without touching the independent agent/workload lifecycle.
const managementReadinessTimer = setInterval(() => {
	if (!fanoutIsReady())
		for (const socket of managementSockets)
			socket.close(1013, "Signaling temporarily unavailable");
}, 1_000);

const managementMaintenanceTimer = setInterval(() => {
	frameBudgets.sweep();
	const discarded = discardedFrames.drain();
	if (discarded)
		console.warn(`[Device] Discarded management frames: ${discarded}`);
}, 30_000);

// The process is live (and /health green) as soon as it listens; fan-out
// readiness is reported separately once Redis is up.
console.log(
	`[${NODE_ID}] Bun signaling server on :${server.port} (fanout=${FANOUT.mode})`,
);

// Initialize Redis after server is created
initializeFanout()
	.then(() => {
		if (REDIS_CONFIG) console.log("[Fanout] Redis fan-out ready");
	})
	.catch((err) => {
		console.error("[Fanout] Initialization failed:", err);
		process.exit(1);
	});

// Graceful shutdown
async function shutdown() {
	clearInterval(managementReadinessTimer);
	clearInterval(managementMaintenanceTimer);
	console.log("[Shutdown] Closing server…");
	server.stop?.();
	// drop presence for all topics owned by this node
	if (sync) {
		for (const t of topicsLocal.keys()) {
			try {
				await sync.hDel(PRESENCE_PREFIX + t, NODE_ID);
			} catch {}
		}
	}
	// close Redis connections
	subStopped = true;
	try {
		await closeSignalRedisClient(pub);
	} catch {}
	try {
		await closeSignalRedisClient(subClient);
	} catch {}
	try {
		await closeSignalRedisClient(sync);
	} catch {}
	process.exit(0);
}
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
