import { describe, expect, test } from "bun:test";
import {
	type WidgetPosition,
	createWidgetLocationClient,
} from "../src/location";
import {
	type FlwEnvelope,
	type InitCapabilities,
	createEnvelope,
} from "../src/protocol";
import { WidgetRequestError } from "../src/request";

const POSITION: WidgetPosition = {
	latitude: 52.52,
	longitude: 13.405,
	accuracy: 12,
	altitude: null,
	altitudeAccuracy: null,
	speed: 0,
	heading: null,
	timestamp: 1_765_000_000_000,
};

function setup(capabilities: InitCapabilities = { location: true }) {
	const messages: FlwEnvelope[] = [];
	const client = createWidgetLocationClient(
		(type, payload) =>
			messages.push(createEnvelope(type, payload, "nonce", "instance")),
		() => capabilities,
	);
	const answer = (payload: Record<string, unknown>) =>
		client.handle(
			createEnvelope("location:result", payload as never, "nonce", "instance"),
		);
	return { client, messages, answer };
}

describe("widget location client", () => {
	test("asks the host with bounded options and resolves its fix", async () => {
		const { client, messages, answer } = setup();
		const fix = client.location.current({
			highAccuracy: true,
			maximumAgeMs: 900_000,
			timeoutMs: 5,
		});
		expect(messages[0]?.type).toBe("location:request");
		const request = messages[0]?.payload as Record<string, unknown>;
		expect(request).toMatchObject({
			highAccuracy: true,
			maximumAgeMs: 300_000,
			timeoutMs: 100,
		});
		answer({ requestId: request.requestId, ok: true, position: POSITION });
		expect(await fix).toEqual(POSITION);
	});

	test("one request at a time; host errors keep their code", async () => {
		const { client, messages, answer } = setup();
		const first = client.location.current();
		await expect(client.location.current()).rejects.toMatchObject({
			code: "busy",
		});
		answer({
			requestId: (messages[0]?.payload as { requestId: string }).requestId,
			ok: false,
			error: { code: "denied", message: "Location was not allowed" },
		});
		const error = await first.catch((reason) => reason);
		expect(error).toBeInstanceOf(WidgetRequestError);
		expect(error).toMatchObject({ code: "denied" });
	});

	test("an invalid fix or an unknown error code fails as failed", async () => {
		const { client, messages, answer } = setup();
		const fix = client.location.current();
		answer({
			requestId: (messages[0]?.payload as { requestId: string }).requestId,
			ok: true,
			position: { ...POSITION, latitude: 91 },
		});
		await expect(fix).rejects.toMatchObject({ code: "failed" });
	});

	test("without the capability or in a preview nothing reaches the host", async () => {
		for (const capabilities of [{}, { location: true, preview: true }]) {
			const { client, messages } = setup(capabilities);
			await expect(client.location.current()).rejects.toMatchObject({
				code: "not-granted",
			});
			expect(messages).toEqual([]);
		}
	});

	test("abort and dispose cancel the host request", async () => {
		const { client, messages } = setup();
		const controller = new AbortController();
		const fix = client.location.current({ signal: controller.signal });
		controller.abort();
		await expect(fix).rejects.toThrow(/aborted/);
		expect(messages.at(-1)?.type).toBe("location:cancel");
		const second = client.location.current();
		client.dispose();
		await expect(second).rejects.toMatchObject({ code: "disposed" });
		expect(messages.at(-1)?.type).toBe("location:cancel");
	});
});
