import { describe, expect, test } from "bun:test";
import {
	type CameraResultPayload,
	type FlwEnvelope,
	MAX_WIDGET_PHOTO_BYTES,
	createEnvelope,
} from "@flow-like/widget-sdk";
import {
	type MicroWidgetCameraRequest,
	cameraErrorCode,
	createMicroWidgetCamera,
	photoSize,
} from "./micro-widget-camera";

function harness(options: { enabled?: boolean; activated?: boolean } = {}) {
	const results: { payload: CameraResultPayload; transfer?: Transferable[] }[] =
		[];
	const opened: (MicroWidgetCameraRequest | null)[] = [];
	let activated = options.activated ?? true;
	const camera = createMicroWidgetCamera({
		enabled: () => options.enabled ?? true,
		activated: () => activated,
		result: (payload, transfer) => results.push({ payload, transfer }),
		open: (request) => opened.push(request),
	});
	const send = (type: "camera:request" | "camera:cancel", payload: unknown) =>
		camera.handle(
			createEnvelope(type, payload as never, "n", "i") as FlwEnvelope,
		);
	return {
		camera,
		results,
		opened,
		request: (requestId: string, overrides: Record<string, unknown> = {}) =>
			send("camera:request", {
				requestId,
				facing: "environment",
				maxSize: 1600,
				quality: 0.85,
				...overrides,
			}),
		cancel: (requestId: string) => send("camera:cancel", { requestId }),
		setActivated: (value: boolean) => {
			activated = value;
		},
		codes: () =>
			results.map(({ payload }) => (payload.ok ? "ok" : payload.error?.code)),
	};
}

describe("micro widget camera", () => {
	test("opens the host view and hands over only the photo", async () => {
		const h = harness();
		h.camera.setVisible(true);
		h.request("camera-1", { maxSize: 800.4 });
		expect(h.opened).toEqual([
			{
				requestId: "camera-1",
				facing: "environment",
				maxSize: 800,
				quality: 0.85,
			},
		]);
		await h.camera.capture("other", {
			blob: new Blob(["x"], { type: "image/jpeg" }),
			width: 1,
			height: 1,
		});
		expect(h.results).toEqual([]);
		await h.camera.capture("camera-1", {
			blob: new Blob([new Uint8Array([1, 2, 3])], { type: "image/jpeg" }),
			width: 800,
			height: 600,
		});
		expect(h.opened.at(-1)).toBeNull();
		const [{ payload, transfer }] = h.results as [(typeof h.results)[number]];
		expect(payload).toMatchObject({
			requestId: "camera-1",
			ok: true,
			mimeType: "image/jpeg",
			width: 800,
			height: 600,
		});
		expect([...new Uint8Array(payload.bytes as ArrayBuffer)]).toEqual([
			1, 2, 3,
		]);
		expect(transfer).toEqual([payload.bytes as ArrayBuffer]);
	});

	test("refuses without the grant, off screen, while open, with bad options and without a tap", () => {
		const denied = harness({ enabled: false });
		denied.camera.setVisible(true);
		denied.request("camera-0");
		expect(denied.codes()).toEqual(["not-granted"]);

		const h = harness();
		h.request("hidden");
		h.camera.setVisible(true);
		h.request("bad", { quality: 2 });
		h.request("facing", { facing: "back" });
		h.setActivated(false);
		h.request("untapped");
		h.setActivated(true);
		h.request("first");
		h.request("second");
		expect(h.codes()).toEqual([
			"paused",
			"invalid",
			"invalid",
			"needs-tap",
			"busy",
		]);
		expect(h.opened.length).toBe(1);
	});

	test("closing, leaving the screen, revoking and reloading close the view", () => {
		const h = harness();
		h.camera.setVisible(true);
		h.request("closed");
		h.camera.dismiss("closed");
		h.request("denied");
		h.camera.dismiss("denied", "denied");
		h.request("hidden");
		h.camera.setVisible(false);
		h.camera.setVisible(true);
		h.request("revoked");
		h.camera.revoke();
		h.request("cancelled-by-widget");
		h.cancel("cancelled-by-widget");
		h.request("reloaded");
		h.camera.reset();
		expect(h.codes()).toEqual(["cancelled", "denied", "paused", "not-granted"]);
		expect(h.opened.filter((request) => request === null).length).toBe(6);
	});

	test("an oversized photo fails instead of being sent", async () => {
		const h = harness();
		h.camera.setVisible(true);
		h.request("camera-1");
		await h.camera.capture("camera-1", {
			blob: { size: MAX_WIDGET_PHOTO_BYTES + 1, type: "image/jpeg" } as Blob,
			width: 4096,
			height: 3072,
		});
		expect(h.codes()).toEqual(["failed"]);
	});

	test("photo size and error mapping", () => {
		expect(photoSize(4032, 3024, 1600)).toEqual({ width: 1600, height: 1200 });
		expect(photoSize(640, 480, 1600)).toEqual({ width: 640, height: 480 });
		expect(photoSize(1080, 1920, 160)).toEqual({ width: 90, height: 160 });
		const named = (name: string) =>
			Object.assign(new Error(name), { name }) as Error;
		expect(cameraErrorCode(named("NotAllowedError"))).toBe("denied");
		expect(cameraErrorCode(named("NotFoundError"))).toBe("unsupported");
		expect(cameraErrorCode(named("NotReadableError"))).toBe("unavailable");
	});
});
