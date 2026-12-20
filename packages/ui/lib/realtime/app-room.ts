import { scopedSignalingUrl } from "./authenticated-websocket";

export interface AppRoomAccess {
	jwt: string;
	topic: string;
	peer_id: string;
	expires_at: number;
	signaling_servers: string[];
	ice_servers?: RTCIceServer[];
	ice_expires_at?: number;
}

export interface AppRoom {
	readonly peerId: string;
	send(peerId: string, data: unknown): void;
	broadcast(data: unknown): void;
	setPresence(data: unknown): void;
	close(): void;
}

type Grant = (
	fingerprint: string,
	signal: AbortSignal,
) => Promise<AppRoomAccess>;
type Emit = (event: string, data: unknown) => void;

const PROTOCOL = "flowlike.realtime.v1";
const ID = /^[0-9a-f]{32}$/;
const MAX_PEERS = 8;
const MESSAGE_BYTES = 16 * 1024;
const PRESENCE_BYTES = 1024;
const MAX_BUFFER = 256 * 1024;
const HEARTBEAT = 10_000;
const encoder = new TextEncoder();
const byteLength = (text: string) => encoder.encode(text).byteLength;
type Content = "presence" | "message";

function packet(type: Content, data: unknown): string {
	const json = JSON.stringify(data);
	if (
		!json ||
		byteLength(json) > (type === "presence" ? PRESENCE_BYTES : MESSAGE_BYTES)
	)
		throw new Error("Room data is missing or too large");
	return `{"type":"${type}","data":${json}}`;
}

function randomId() {
	return Array.from(crypto.getRandomValues(new Uint8Array(16)), (n) =>
		n.toString(16).padStart(2, "0"),
	).join("");
}

async function roomCertificate() {
	if (
		typeof RTCPeerConnection === "undefined" ||
		!RTCPeerConnection.generateCertificate
	)
		throw new Error("WebRTC rooms are unavailable on this device");
	const certificate = await RTCPeerConnection.generateCertificate({
		name: "ECDSA",
		namedCurve: "P-256",
	} as EcKeyGenParams);
	let value = certificate
		.getFingerprints?.()
		.find((fp) => fp.algorithm?.toLowerCase() === "sha-256")?.value;
	if (!value) {
		// Some WebViews expose the fingerprint only in the SDP. Creating an offer
		// without setting it locally does not start gathering network candidates.
		const pc = new RTCPeerConnection({ certificates: [certificate] });
		try {
			pc.createDataChannel("probe");
			value = /^a=fingerprint:sha-256 ([0-9a-f:]+)$/im.exec(
				(await pc.createOffer()).sdp ?? "",
			)?.[1];
		} finally {
			pc.close();
		}
	}
	const fingerprint = value?.replaceAll(":", "").toLowerCase();
	if (!fingerprint || !/^[0-9a-f]{64}$/.test(fingerprint))
		throw new Error("The browser could not identify its room certificate");
	return { certificate, fingerprint };
}

/** Exchange one complete SDP per side, so ICE candidates go only to the intended peer. */
function gather(pc: RTCPeerConnection) {
	if (pc.iceGatheringState === "complete") return Promise.resolve();
	return new Promise<void>((resolve) => {
		const finish = () => {
			clearTimeout(timer);
			pc.onicegatheringstatechange = null;
			resolve();
		};
		const timer = setTimeout(finish, 5_000);
		pc.onicegatheringstatechange = () => {
			if (pc.iceGatheringState === "complete") finish();
		};
	});
}

interface Peer {
	id: string;
	pc: RTCPeerConnection;
	channel: RTCDataChannel;
	opened: boolean;
	deadline: number;
	expiry?: ReturnType<typeof setTimeout>;
	relayExpiry?: ReturnType<typeof setTimeout>;
	tokens: number;
	refill: number;
}

class HostRoom implements AppRoom {
	private readonly peers = new Map<string, Peer>();
	private readonly controller = new AbortController();
	private socket?: WebSocket;
	private access?: AppRoomAccess;
	private heartbeat?: ReturnType<typeof setInterval>;
	private refresh?: ReturnType<typeof setTimeout>;
	private expiry?: ReturnType<typeof setTimeout>;
	private presence?: string;
	private retry = 0;
	private connecting = false;
	private started = false;

	constructor(
		private readonly grant: Grant,
		private readonly emit: Emit,
		private readonly signal: AbortSignal,
		private readonly identity: Awaited<ReturnType<typeof roomCertificate>>,
	) {}

	get peerId() {
		return this.access?.peer_id ?? "";
	}

	async start() {
		this.signal.throwIfAborted();
		this.signal.addEventListener("abort", this.close, { once: true });
		try {
			await this.connect();
			this.started = true;
			this.heartbeat = setInterval(() => {
				if (this.active()) this.publish({ type: "heartbeat" });
			}, HEARTBEAT);
			return this;
		} catch (error) {
			this.close();
			throw error;
		}
	}

	private active(): boolean {
		if (this.controller.signal.aborted || !this.access) return false;
		if (Date.now() < this.access.expires_at * 1000) return true;
		this.stop("Access expired");
		return false;
	}

	private async connect() {
		if (this.connecting) return;
		this.connecting = true;
		try {
			await this.openSocket();
		} finally {
			this.connecting = false;
		}
	}

	private async openSocket() {
		const signal = AbortSignal.any([
			this.controller.signal,
			AbortSignal.timeout(15_000),
		]);
		let access: AppRoomAccess;
		try {
			access = await this.grant(this.identity.fingerprint, signal);
		} catch {
			this.stop("Room access could not be renewed");
			throw new Error("Room access denied");
		}
		signal.throwIfAborted();
		if (
			typeof access.peer_id !== "string" ||
			!ID.test(access.peer_id) ||
			!/^app-room:[0-9a-f]{32}:v1$/.test(access.topic) ||
			!access.jwt ||
			!access.signaling_servers?.length ||
			!Number.isSafeInteger(access.expires_at) ||
			access.expires_at * 1000 <= Date.now() ||
			(this.access &&
				(this.access.topic !== access.topic || this.peerId !== access.peer_id))
		) {
			this.stop("Room access changed");
			throw new Error("The hub returned invalid room access");
		}
		const endpoint =
			access.signaling_servers[this.retry % access.signaling_servers.length];
		const url = await scopedSignalingUrl(endpoint, access.topic);
		const { protocol, hostname } = new URL(url);
		if (
			protocol !== "wss:" &&
			!["localhost", "127.0.0.1", "[::1]"].includes(hostname)
		)
			throw new Error("Remote room signaling requires a secure WebSocket");
		signal.throwIfAborted();
		this.disconnect();
		const socket = new WebSocket(url, [PROTOCOL, `flowlike.jwt.${access.jwt}`]);
		this.socket = socket;
		await new Promise<void>((resolve, reject) => {
			const failed = () => reject(new Error("Room signaling is unavailable"));
			signal.addEventListener("abort", failed, { once: true });
			socket.onclose = socket.onerror = failed;
			socket.onopen = () => {
				if (socket.protocol !== PROTOCOL) return failed();
				socket.send(
					JSON.stringify({ type: "subscribe", topics: [access.topic] }),
				);
				socket.send(JSON.stringify({ type: "ping" }));
			};
			socket.onmessage = ({ data }) => {
				if (data !== '{"type":"pong"}') return;
				signal.removeEventListener("abort", failed);
				resolve();
			};
		});
		signal.throwIfAborted();
		this.access = access;
		this.retry = 0;
		socket.onmessage = ({ data }) => this.receiveSignal(data);
		socket.onerror = null;
		socket.onclose = () => {
			this.disconnect();
			if (!this.connecting) this.schedule(1_000);
		};
		const remaining = access.expires_at * 1000 - Date.now();
		clearTimeout(this.expiry);
		this.expiry = setTimeout(
			() => this.stop("Access expired"),
			Math.max(0, remaining),
		);
		const refreshAt = Math.min(
			access.expires_at,
			access.ice_expires_at ?? access.expires_at,
		);
		this.schedule(Math.max(1_000, refreshAt * 1000 - Date.now() - 60_000));
		this.publish({ type: "hello" });
	}

	private schedule(delay: number) {
		clearTimeout(this.refresh);
		this.refresh = setTimeout(() => {
			if (!this.active()) return;
			// A refused renewal closes the data channels too. A dropped socket can
			// reconnect with a fresh grant until the last confirmed lease ends.
			void this.connect().catch(() => {
				if (!this.active()) return;
				if (++this.retry >= 3) this.stop("Room access could not be renewed");
				else {
					this.disconnect();
					this.schedule(this.retry * 2_000);
				}
			});
		}, delay);
	}

	private disconnect() {
		const socket = this.socket;
		this.socket = undefined;
		if (!socket) return;
		socket.onmessage = socket.onopen = socket.onerror = socket.onclose = null;
		socket.close();
	}

	private publish(data: unknown) {
		if (this.socket?.readyState !== WebSocket.OPEN || !this.access) return;
		if (this.socket.bufferedAmount > MAX_BUFFER) return;
		this.socket.send(
			JSON.stringify({ type: "publish", topic: this.access.topic, data }),
		);
	}

	private receiveSignal(raw: unknown) {
		if (!this.active() || typeof raw !== "string" || raw.length > 65_536)
			return;
		let frame: {
			type?: unknown;
			topic?: unknown;
			data?: Record<string, unknown>;
		};
		try {
			frame = JSON.parse(raw);
		} catch {
			return;
		}
		const { peerId, expiresAt, type, to, sdp, id } = frame?.data ?? {};
		const topic = this.access?.topic;
		if (
			frame?.type !== "publish" ||
			typeof peerId !== "string" ||
			!ID.test(peerId) ||
			peerId === this.peerId ||
			typeof expiresAt !== "number" ||
			!Number.isSafeInteger(expiresAt) ||
			expiresAt * 1000 <= Date.now() ||
			(to === undefined
				? frame.topic !== topic
				: to !== this.peerId || frame.topic !== `${topic}:to:${this.peerId}`)
		)
			return;
		const peer = this.peers.get(peerId);
		if (type === "leave") return this.drop(peerId);
		if (type === "hello" || type === "heartbeat") {
			if (peer) {
				if (peer.opened) this.touch(peerId, peer, expiresAt);
				return;
			}
			if (this.peers.size >= MAX_PEERS) return;
			// Only the lower ID offers. A direct heartbeat lets a new offerer
			// discover peers without waiting for the next periodic announcement.
			if (this.peerId < peerId) {
				void this.negotiate(peerId, expiresAt, randomId());
			} else if (type === "hello") {
				this.publish({ type: "heartbeat", to: peerId });
			}
			return;
		}
		if (
			to !== this.peerId ||
			typeof sdp !== "string" ||
			typeof id !== "string" ||
			!ID.test(id)
		)
			return;
		if (
			type === "offer" &&
			!peer &&
			this.peerId > peerId &&
			this.peers.size < MAX_PEERS
		) {
			void this.negotiate(peerId, expiresAt, id, sdp);
		} else if (
			type === "answer" &&
			peer?.id === id &&
			peer.pc.signalingState === "have-local-offer"
		) {
			void peer.pc
				.setRemoteDescription({ type, sdp })
				.catch(() => this.drop(peerId, peer));
		}
	}

	private touch(peerId: string, peer: Peer, expiresAt: number) {
		clearTimeout(peer.expiry);
		const now = Date.now();
		peer.deadline = Math.min(now + HEARTBEAT * 3.5, expiresAt * 1000);
		peer.expiry = setTimeout(
			() => this.drop(peerId, peer),
			Math.max(0, peer.deadline - now),
		);
	}

	private async negotiate(
		peerId: string,
		expiresAt: number,
		id: string,
		offer?: string,
	) {
		let pc: RTCPeerConnection | undefined;
		let peer: Peer | undefined;
		try {
			pc = new RTCPeerConnection({
				certificates: [this.identity.certificate],
				iceServers: this.access?.ice_servers ?? [],
			});
			const channel = pc.createDataChannel("app-room", {
				negotiated: true,
				id: 0,
				ordered: true,
			});
			const current: Peer = {
				id,
				pc,
				channel,
				opened: false,
				deadline: 0,
				tokens: 60,
				refill: Date.now(),
			};
			peer = current;
			this.peers.set(peerId, current);
			this.touch(peerId, current, expiresAt);
			const drop = () => this.drop(peerId, current);
			const relayExpiry = this.access?.ice_expires_at;
			if (relayExpiry) {
				// A TURN allocation keeps its initial credential. Retire only affected
				// peers so the next heartbeat reconnects them with the renewed grant.
				current.relayExpiry = setTimeout(
					() => {
						const transport = current.pc.sctp?.transport?.iceTransport;
						if (
							transport?.getSelectedCandidatePair?.()?.local?.type === "relay"
						)
							drop();
					},
					Math.max(0, relayExpiry * 1000 - Date.now() - 20_000),
				);
			}
			pc.ondatachannel = drop;
			pc.onconnectionstatechange = () => {
				if (
					current.pc.connectionState === "failed" ||
					current.pc.connectionState === "closed"
				)
					drop();
			};
			channel.onerror = channel.onclose = drop;
			channel.onopen = () => {
				if (
					!this.active() ||
					Date.now() >= current.deadline ||
					this.peers.get(peerId) !== current
				)
					return drop();
				current.opened = true;
				if (this.presence) channel.send(this.presence);
				this.emit("joined", { peerId });
			};
			channel.onmessage = ({ data }) => this.receiveData(peerId, current, data);
			if (offer) await pc.setRemoteDescription({ type: "offer", sdp: offer });
			await pc.setLocalDescription(
				offer ? await pc.createAnswer() : await pc.createOffer(),
			);
			await gather(pc);
			if (this.active() && this.peers.get(peerId) === current)
				this.publish({
					type: offer ? "answer" : "offer",
					id,
					to: peerId,
					sdp: pc.localDescription?.sdp,
				});
		} catch {
			if (peer) this.drop(peerId, peer);
			else pc?.close();
		}
	}

	private receiveData(peerId: string, peer: Peer, raw: unknown) {
		if (!this.active() || !peer.opened || this.peers.get(peerId) !== peer)
			return;
		const now = Date.now();
		peer.tokens = Math.min(60, peer.tokens + (now - peer.refill) * 0.06);
		peer.refill = now;
		if (
			now >= peer.deadline ||
			peer.tokens-- < 1 ||
			typeof raw !== "string" ||
			raw.length > MESSAGE_BYTES + 32 ||
			byteLength(raw) > MESSAGE_BYTES + 32
		)
			return this.drop(peerId, peer);
		let frame: { type: unknown; data?: unknown };
		try {
			frame = JSON.parse(raw, (_key, value) => {
				if (typeof value === "number" && !Number.isFinite(value))
					throw new Error();
				return value;
			});
			if (frame.type !== "message" && frame.type !== "presence")
				throw new Error();
			packet(frame.type, frame.data);
		} catch {
			return this.drop(peerId, peer);
		}
		this.emit(frame.type, { peerId, data: frame.data });
	}

	private drop(peerId: string, expected?: Peer) {
		const peer = this.peers.get(peerId);
		if (!peer || (expected && peer !== expected)) return;
		this.peers.delete(peerId);
		clearTimeout(peer.expiry);
		clearTimeout(peer.relayExpiry);
		peer.channel.onopen =
			peer.channel.onclose =
			peer.channel.onmessage =
			peer.channel.onerror =
				null;
		peer.pc.onconnectionstatechange = peer.pc.ondatachannel = null;
		peer.channel.close();
		peer.pc.close();
		if (peer.opened && !this.controller.signal.aborted)
			this.emit("left", { peerId });
	}

	private deliver(payload: string, peerId?: string) {
		if (!this.active()) throw new Error("The room is closed");
		const targets =
			peerId === undefined
				? [...this.peers.values()].filter((peer) => peer.opened)
				: [this.peers.get(peerId)];
		const channels = targets.map((peer) => {
			if (
				!peer?.opened ||
				peer.channel.readyState !== "open" ||
				Date.now() >= peer.deadline
			)
				throw new Error("The room peer is unavailable");
			if (peer.channel.bufferedAmount + byteLength(payload) > MAX_BUFFER)
				throw new Error("The room peer is busy");
			return peer.channel;
		});
		for (const channel of channels) channel.send(payload);
	}

	send(peerId: string, data: unknown) {
		if (typeof peerId !== "string" || !ID.test(peerId))
			throw new Error("Invalid room peer");
		this.deliver(packet("message", data), peerId);
	}

	broadcast(data: unknown) {
		this.deliver(packet("message", data));
	}

	setPresence(data: unknown) {
		const payload = packet("presence", data);
		this.deliver(payload);
		this.presence = payload;
	}

	close = () => this.stop("Closed");

	private stop(reason: string) {
		if (this.controller.signal.aborted) return;
		this.signal.removeEventListener("abort", this.close);
		this.controller.abort();
		clearInterval(this.heartbeat);
		clearTimeout(this.refresh);
		clearTimeout(this.expiry);
		this.publish({ type: "leave" });
		this.disconnect();
		for (const id of this.peers.keys()) this.drop(id);
		if (this.started) this.emit("closed", { reason });
	}
}

export async function openAppRoom(
	grant: Grant,
	emit: Emit,
	signal: AbortSignal,
): Promise<AppRoom> {
	signal.throwIfAborted();
	return new HostRoom(grant, emit, signal, await roomCertificate()).start();
}
