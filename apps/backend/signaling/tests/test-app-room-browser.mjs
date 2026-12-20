// Run from the repository with node apps/backend/signaling/tests/test-app-room-browser.mjs.
// Browser pages in two app scopes use real WebRTC and an authenticated, local signaling server.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:http";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { SignJWT, exportSPKI, generateKeyPair } from "jose";
import puppeteer from "puppeteer";

const source = fileURLToPath(
	new URL("../../../../packages/ui/lib/realtime/app-room.ts", import.meta.url),
);
const bundle = execFileSync("bun", ["build", source, "--target=browser"]);
const web = createServer((request, response) => {
	if (request.url === "/room.js") {
		response.setHeader("Content-Type", "text/javascript");
		response.end(bundle);
	} else {
		response.setHeader("Content-Type", "text/html");
		response.end("<!doctype html><title>App room</title>");
	}
});
const { publicKey, privateKey } = await generateKeyPair("ES256");
web.listen(0, "127.0.0.1");
await once(web, "listening");
const origin = `http://127.0.0.1:${web.address().port}`;
const signaling = spawn("bun", ["server.ts"], {
	cwd: new URL("..", import.meta.url),
	env: {
		PATH: process.env.PATH,
		HOME: process.env.HOME,
		PORT: "0",
		SIGNAL_HOST: "127.0.0.1",
		REALTIME_FANOUT_MODE: "local",
		REALTIME_ALLOWED_ORIGINS: origin,
		BACKEND_PUB: Buffer.from(await exportSPKI(publicKey)).toString("base64"),
	},
	stdio: ["ignore", "pipe", "inherit"],
});

const firstRoom = "a".repeat(32);
let browser;
try {
	let port;
	for await (const line of createInterface({ input: signaling.stdout })) {
		port = line.match(/on :(\d+)/)?.[1];
		if (port) break;
	}
	assert(port, "signaling failed to listen");
	browser = await puppeteer.launch({
		headless: true,
		executablePath:
			process.env.CHROME_EXECUTABLE_PATH ||
			(process.platform === "darwin"
				? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
				: undefined),
	});
	async function open(peer, room = firstRoom, account = peer) {
		const page = await browser.newPage();
		page.setDefaultTimeout(15_000);
		page.on("pageerror", (e) => console.error(e));
		await page.goto(origin);
		let initialFingerprint;
		await page.exposeFunction("access", async (fingerprint) => {
			assert.match(fingerprint, /^[0-9a-f]{64}$/);
			const now = Math.floor(Date.now() / 1000);
			// The first grant renews during the test without changing peer IDs.
			const expires = now + (initialFingerprint ? 300 : 64);
			initialFingerprint ??= fingerprint;
			assert.equal(fingerprint, initialFingerprint);
			const jwt = await new SignJWT({
				typ: "app_room",
				scope: "app.room",
				app_room: room,
				peer_id: peer,
				fingerprint,
			})
				.setProtectedHeader({
					alg: "ES256",
					typ: "flow-like-app-room+jwt",
					kid: "test",
				})
				.setIssuer("flow-like")
				.setAudience("flow-like-app-room")
				.setSubject(account)
				.setJti(crypto.randomUUID())
				.setIssuedAt(now)
				.setNotBefore(now - 30)
				.setExpirationTime(expires)
				.sign(privateKey);
			return {
				jwt,
				topic: `app-room:${room}:v1`,
				peer_id: peer,
				expires_at: expires,
				signaling_servers: [`ws://127.0.0.1:${port}`],
			};
		});
		await page.evaluate(async () => {
			const { openAppRoom } = await import("/room.js");
			window.events = [];
			window.grants = 0;
			window.stopRoom = new AbortController();
			window.room = await openAppRoom(
				async (fp) => {
					const access = await window.access(fp);
					window.grants++;
					return access;
				},
				(event, data) => window.events.push({ event, data }),
				window.stopRoom.signal,
			);
		});
		return page;
	}

	const aliceId = "1".repeat(32);
	const bobId = "2".repeat(32);
	const alice = await open(aliceId);
	// Alice also runs the same widget in a second app. Her other page cannot discover this room.
	const otherApp = await open("3".repeat(32), "b".repeat(32), aliceId);
	await otherApp.evaluate(() => window.room.setPresence({ cursor: 9 }));
	await alice.evaluate(() => window.room.setPresence({ cursor: 7 }));
	const bob = await open(bobId);
	const event = async (page, type) => {
		const value = await page.waitForFunction(
			(name) => window.events.find((e) => e.event === name),
			{ polling: 100 },
			type,
		);
		return (await value.jsonValue()).data;
	};
	assert.deepEqual(await event(alice, "joined"), { peerId: bobId });
	assert.deepEqual(await event(bob, "presence"), {
		peerId: aliceId,
		data: { cursor: 7 },
	});
	await bob.evaluate((id) => window.room.send(id, { ok: true }), aliceId);
	assert.deepEqual(await event(alice, "message"), {
		peerId: bobId,
		data: { ok: true },
	});
	for (const page of [alice, bob])
		await page.waitForFunction(() => window.grants === 2, { polling: 100 });
	await alice.evaluate(() => window.room.broadcast("done"));
	assert.deepEqual(await event(bob, "message"), {
		peerId: aliceId,
		data: "done",
	});
	await bob.evaluate(() => window.stopRoom.abort());
	assert.deepEqual(await event(alice, "left"), { peerId: bobId });
	assert.deepEqual(await otherApp.evaluate(() => window.events), []);
	await otherApp.evaluate(() => window.room.close());
	await alice.evaluate(() => window.room.close());
	console.log(
		"Authenticated WebRTC messages, presence, renewal, broadcast and disconnect passed.",
	);
} finally {
	await browser?.close();
	signaling.kill();
	web.close();
}
