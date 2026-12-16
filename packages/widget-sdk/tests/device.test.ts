import { describe, expect, test } from "bun:test";
import {
	type WidgetDeviceSupport,
	createWidgetDeviceClient,
} from "../src/device";
import {
	type FlwEnvelope,
	type InitCapabilities,
	createEnvelope,
} from "../src/protocol";

const ALL: WidgetDeviceSupport = {
	clipboard: true,
	share: true,
	fullscreen: true,
	wakeLock: true,
	haptics: true,
};

function setup(capabilities: InitCapabilities = { device: ALL }) {
	const messages: FlwEnvelope[] = [];
	const client = createWidgetDeviceClient(
		(type, payload) =>
			messages.push(createEnvelope(type, payload, "nonce", "instance")),
		() => capabilities,
	);
	const host = (type: "device:result" | "device:state", payload: unknown) =>
		client.handle(createEnvelope(type, payload as never, "nonce", "instance"));
	const last = () => messages.at(-1)?.payload as Record<string, unknown>;
	return { client, messages, host, last };
}

describe("widget device client", () => {
	test("each action travels as one request and settles with the host's answer", async () => {
		const { client, host, last } = setup();
		const copied = client.device.copyText("hello");
		expect(last()).toMatchObject({ action: "copyText", text: "hello" });
		host("device:result", { requestId: last().requestId, ok: true });
		await copied;

		const shared = client.device.share({
			title: "Score",
			url: "https://example.com/s/1",
		});
		expect(last()).toMatchObject({
			action: "share",
			data: { title: "Score", url: "https://example.com/s/1" },
		});
		host("device:result", {
			requestId: last().requestId,
			ok: false,
			error: { code: "needs-tap", message: "Tap the widget first" },
		});
		await expect(shared).rejects.toMatchObject({ code: "needs-tap" });

		const fullscreen = client.device.setFullscreen(true);
		expect(last()).toMatchObject({ action: "fullscreen", on: true });
		host("device:result", { requestId: last().requestId, ok: true });
		await fullscreen;
		host("device:state", { fullscreen: true, awake: false });
		expect(client.device.$state.get()).toEqual({
			fullscreen: true,
			awake: false,
		});
	});

	test("unsupported calls and bad input never reach the host", async () => {
		const { client, messages } = setup({
			device: { ...ALL, share: false, wakeLock: false, haptics: false },
		});
		await expect(client.device.share({ text: "x" })).rejects.toMatchObject({
			code: "unsupported",
		});
		await expect(client.device.keepAwake(true)).rejects.toMatchObject({
			code: "unsupported",
		});
		client.device.haptic("heavy");
		await expect(
			client.device.copyText("x".repeat(1024 * 1024 + 1)),
		).rejects.toMatchObject({ code: "invalid" });
		expect(messages).toEqual([]);

		const sharing = setup();
		for (const data of [
			{},
			{ url: "javascript:alert(1)" },
			{ text: "x".repeat(4097) },
		])
			await expect(sharing.client.device.share(data)).rejects.toMatchObject({
				code: "invalid",
			});
		expect(sharing.messages).toEqual([]);
	});

	test("haptics are fire and forget with known kinds only", () => {
		const { client, messages } = setup();
		client.device.haptic();
		client.device.haptic("thump" as never);
		expect(messages.map((m) => m.payload)).toEqual([
			{ requestId: "haptic-1", action: "haptic", kind: "light" },
		]);
	});

	test("a new connection clears the state and rejects open requests", async () => {
		const { client, host } = setup();
		host("device:state", { fullscreen: true, awake: true });
		const awake = client.device.keepAwake(false);
		client.reset();
		await expect(awake).rejects.toMatchObject({ code: "connection-replaced" });
		expect(client.device.$state.get()).toEqual({
			fullscreen: false,
			awake: false,
		});
	});
});
