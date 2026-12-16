import { describe, expect, test } from "bun:test";
import { createWidgetCameraClient } from "../src/camera";
import {
	type FlwEnvelope,
	type InitCapabilities,
	createEnvelope,
} from "../src/protocol";

function setup(capabilities: InitCapabilities = { camera: true }) {
	const messages: FlwEnvelope[] = [];
	const client = createWidgetCameraClient(
		(type, payload) =>
			messages.push(createEnvelope(type, payload, "nonce", "instance")),
		() => capabilities,
	);
	const answer = (payload: Record<string, unknown>) =>
		client.handle(
			createEnvelope("camera:result", payload as never, "nonce", "instance"),
		);
	const requestId = () =>
		(messages.at(-1)?.payload as { requestId: string }).requestId;
	return { client, messages, answer, requestId };
}

describe("widget camera client", () => {
	test("clamps the options and resolves the photo", async () => {
		const { client, messages, answer, requestId } = setup();
		const photo = client.camera.capturePhoto({
			facing: "user",
			maxSize: 99_999,
			quality: 0.1,
		});
		expect(messages[0]?.payload).toMatchObject({
			facing: "user",
			maxSize: 4096,
			quality: 0.5,
		});
		const bytes = new Uint8Array([255, 216, 255]).buffer;
		answer({
			requestId: requestId(),
			ok: true,
			bytes,
			mimeType: "image/jpeg",
			width: 4,
			height: 3,
		});
		expect(await photo).toEqual({
			bytes,
			mimeType: "image/jpeg",
			width: 4,
			height: 3,
		});
	});

	test("a closed camera view rejects as cancelled", async () => {
		const { client, answer, requestId } = setup();
		const photo = client.camera.capturePhoto();
		answer({
			requestId: requestId(),
			ok: false,
			error: { code: "cancelled", message: "Closed" },
		});
		await expect(photo).rejects.toMatchObject({ code: "cancelled" });
	});

	test("a result without bytes fails and a preview is never granted", async () => {
		const { client, answer, requestId } = setup();
		const photo = client.camera.capturePhoto();
		answer({ requestId: requestId(), ok: true, mimeType: "image/jpeg" });
		await expect(photo).rejects.toMatchObject({ code: "failed" });

		const preview = setup({ camera: true, preview: true });
		await expect(preview.client.camera.capturePhoto()).rejects.toMatchObject({
			code: "not-granted",
		});
		expect(preview.messages).toEqual([]);
	});

	test("a new connection rejects the open request without cancelling it twice", async () => {
		const { client, messages } = setup();
		const photo = client.camera.capturePhoto();
		client.reset();
		await expect(photo).rejects.toMatchObject({ code: "connection-replaced" });
		expect(messages.map((m) => m.type)).toEqual(["camera:request"]);
	});
});
