import { describe, expect, test } from "bun:test";
import { SignJWT, exportSPKI, generateKeyPair } from "jose";
import { APP_ROOM_AUDIENCE, peerInbox, relayAppSignal } from "../app-room";
import {
	REALTIME_PROTOCOL,
	REALTIME_TOKEN_PROTOCOL_PREFIX,
	createRealtimeAuthenticator,
} from "../auth";

const origin = "https://app.example.com";
const room = "a".repeat(32);
const peerId = "1".repeat(32);
const target = "2".repeat(32);
const fingerprint = "ab".repeat(32);
const topic = `app-room:${room}:v1`;
const now = Math.floor(Date.now() / 1000);
const expiresAt = now + 300;
const peer = { peerId, fingerprint, topic, expiresAt };
const { publicKey, privateKey } = await generateKeyPair("ES256");
const authorize = await createRealtimeAuthenticator({
	insecureLocalDev: false,
	issuer: "flow-like",
	audience: "y-webrtc",
	publicKeyPem: await exportSPKI(publicKey),
	allowedOrigins: new Set([origin]),
});
async function admission(extra = {}, typ = "flow-like-app-room+jwt") {
	const token = await new SignJWT({
		typ: "app_room",
		aud: APP_ROOM_AUDIENCE,
		scope: "app.room",
		peer_id: peerId,
		app_room: room,
		fingerprint,
		exp: expiresAt,
		...extra,
	})
		.setProtectedHeader({ alg: "ES256", typ, kid: "backend-es256-v1" })
		.setIssuer("flow-like")
		.setSubject("user")
		.setJti("token")
		.setIssuedAt(now)
		.setNotBefore(now - 30)
		.sign(privateKey);
	return authorize(
		origin,
		`${REALTIME_PROTOCOL}, ${REALTIME_TOKEN_PROTOCOL_PREFIX}${token}`,
	);
}

describe("authenticated app rooms", () => {
	test("binds a short-lived peer to a single room and certificate", async () => {
		const access = await admission();
		expect(access.allowedTopic).toBe(topic);
		expect(access.appPeer).toEqual(peer);
		expect(access.subject).toBe("user");
	});
	test("rejects mixed, unbound, overlong and cross-purpose grants", async () => {
		for (const extra of [
			{ app_id: "app", board_id: "board" },
			{ conversation_id: "other" },
			{ bot_screens: room },
			{ scope: "realtime.read" },
			{ aud: "y-webrtc" },
			{ typ: "realtime" },
			{ peer_id: "other" },
			{ fingerprint: "ab" },
			{ app_room: "other:room" },
			{ exp: expiresAt + 1 },
			{
				typ: "realtime",
				scope: "realtime.read",
				aud: "y-webrtc",
				app_id: "app",
				board_id: "board",
			},
		])
			await expect(admission(extra)).rejects.toThrow();
		await expect(admission({}, "JWT")).rejects.toThrow();
	});
	test("stamps discovery from the grant and never broadcasts arbitrary payloads", () => {
		expect(
			relayAppSignal(peer, {
				type: "hello",
				peerId: target,
				expiresAt: 0,
				sdp: "private",
			}),
		).toEqual({ topic, data: { type: "hello", peerId, expiresAt } });
		expect(
			relayAppSignal(peer, { type: "message", data: "payload" }),
		).toBeNull();
	});
	test("routes SDP only to the intended peer and enforces a single matching data fingerprint", () => {
		const fp = `a=fingerprint:sha-256 ${Array(32).fill("AB").join(":")}\r\n`;
		const sdp = `v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n${fp}`;
		const offer = { type: "offer", id: "7".repeat(32), to: target, sdp };
		expect(relayAppSignal(peer, offer)).toEqual({
			topic: peerInbox(topic, target),
			data: { ...offer, peerId, expiresAt },
		});
		for (const invalid of [
			{ to: undefined },
			{ to: peerId },
			{ id: "wrong" },
			{ sdp: sdp + fp },
			{ sdp: sdp.replace("AB", "CD") },
			{ sdp: `${sdp}m=audio 9 UDP/TLS/RTP/SAVPF 0\r\n` },
			{ sdp: sdp.replace("application", "video") },
		])
			expect(relayAppSignal(peer, { ...offer, ...invalid })).toBeNull();
	});
});
