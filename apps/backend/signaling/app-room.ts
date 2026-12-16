export const APP_ROOM_AUDIENCE = "flow-like-app-room";
const APP_ROOM_FIELDS = new Set([
	"typ",
	"aud",
	"scope",
	"iss",
	"sub",
	"app_room",
	"peer_id",
	"fingerprint",
	"jti",
	"iat",
	"nbf",
	"exp",
]);
const isId = (value: unknown): value is string =>
	typeof value === "string" && /^[0-9a-f]{32}$/.test(value);

export type AppRoomPeer = {
	topic: string;
	peerId: string;
	fingerprint: string;
	expiresAt: number;
};

/** Call only after verifying the signature, issuer, subject and time claims. */
export function appRoomPeer(
	claims: Record<string, unknown>,
	issuedAt: number,
	expiresAt: number,
): AppRoomPeer {
	if (
		claims.typ !== "app_room" ||
		claims.aud !== APP_ROOM_AUDIENCE ||
		claims.scope !== "app.room" ||
		expiresAt - issuedAt > 300 ||
		Object.keys(claims).some((key) => !APP_ROOM_FIELDS.has(key)) ||
		!isId(claims.app_room) ||
		!isId(claims.peer_id) ||
		typeof claims.fingerprint !== "string" ||
		!/^[0-9a-f]{64}$/.test(claims.fingerprint)
	)
		throw new Error("Invalid app room grant");
	return {
		topic: `app-room:${claims.app_room}:v1`,
		peerId: claims.peer_id,
		fingerprint: claims.fingerprint,
		expiresAt,
	};
}

export const peerInbox = (room: string, peerId: string) =>
	`${room}:to:${peerId}`;

/** Accept a single data channel negotiation with the DTLS certificate bound to the grant. */
function matchesCertificate(sdp: unknown, fingerprint: string): sdp is string {
	if (
		typeof sdp !== "string" ||
		sdp.length > 32_768 ||
		!sdp.startsWith("v=0") ||
		sdp.includes("\0")
	)
		return false;
	const lines = sdp.split(/[\r\n]+/);
	const media = lines.filter((line) => /^\s*m\s*=/i.test(line));
	const fingerprints = lines.filter((line) => /fingerprint/i.test(line));
	if (media.length !== 1 || fingerprints.length !== 1) return false;
	const value =
		/^a=fingerprint:sha-256 ((?:[0-9a-f]{2}:){31}[0-9a-f]{2})$/i.exec(
			fingerprints[0] ?? "",
		)?.[1];
	return (
		/^m=application \d+ UDP\/DTLS\/SCTP webrtc-datachannel$/.test(
			media[0] ?? "",
		) && value?.replaceAll(":", "").toLowerCase() === fingerprint
	);
}

/** Only discovery reaches the whole room. Never forward a client-supplied sender or topic. */
export function relayAppSignal(peer: AppRoomPeer, value: unknown) {
	if (!value || typeof value !== "object" || Array.isArray(value)) return null;
	const { type, to, sdp, id } = value as Record<string, unknown>;
	const sender = { peerId: peer.peerId, expiresAt: peer.expiresAt };
	if (
		(type === "hello" || type === "heartbeat" || type === "leave") &&
		to === undefined
	) {
		return { topic: peer.topic, data: { ...sender, type } };
	}
	if (!isId(to) || to === peer.peerId) return null;
	const topic = peerInbox(peer.topic, to);
	if (type === "heartbeat") return { topic, data: { ...sender, type, to } };
	if (
		(type !== "offer" && type !== "answer") ||
		!isId(id) ||
		!matchesCertificate(sdp, peer.fingerprint)
	)
		return null;
	return { topic, data: { ...sender, type, to, sdp, id } };
}
