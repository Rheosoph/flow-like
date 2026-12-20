import { describe, expect, test } from "bun:test";
import {
	type FlwEnvelope,
	type LocationResultPayload,
	type WidgetPosition,
	createEnvelope,
} from "@flow-like/widget-sdk";
import { DeviceError } from "../../lib/device-bridge";
import {
	type MicroWidgetLocate,
	type MicroWidgetLocationOptions,
	createMicroWidgetLocation,
	locationErrorCode,
} from "./micro-widget-location";

const FIX = {
	geometry: { type: "Point", coordinates: [13.4, 52.5] },
	latitude: 52.5,
	longitude: 13.4,
	accuracy: 12,
	altitude: null,
	altitudeAccuracy: null,
	speed: null,
	heading: null,
	timestamp: 1_700_000_000_000,
} as WidgetPosition;

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

function harness(
	options: { enabled?: boolean; locate?: MicroWidgetLocate } = {},
) {
	const results: LocationResultPayload[] = [];
	const calls: { options: MicroWidgetLocationOptions; signal: AbortSignal }[] =
		[];
	let enabled = options.enabled ?? true;
	const location = createMicroWidgetLocation({
		enabled: () => enabled,
		result: (payload) => results.push(payload),
		locate:
			options.locate ??
			(async (request, signal) => {
				calls.push({ options: request, signal });
				return FIX;
			}),
	});
	const send = (
		type: "location:request" | "location:cancel",
		payload: unknown,
	) =>
		location.handle(
			createEnvelope(type, payload as never, "n", "i") as FlwEnvelope,
		);
	return {
		location,
		results,
		calls,
		request: (requestId: string, overrides: Record<string, unknown> = {}) =>
			send("location:request", {
				requestId,
				highAccuracy: false,
				maximumAgeMs: 0,
				timeoutMs: 10_000,
				...overrides,
			}),
		cancel: (requestId: string) => send("location:cancel", { requestId }),
		setEnabled: (value: boolean) => {
			enabled = value;
		},
	};
}

const codes = (results: LocationResultPayload[]) =>
	results.map((result) => (result.ok ? "ok" : result.error?.code));

describe("micro widget location", () => {
	test("answers with the position, without the GeoJSON extras", async () => {
		const h = harness();
		h.location.setVisible(true);
		h.request("location-1", { highAccuracy: true, maximumAgeMs: 5000 });
		await tick();
		expect(h.calls[0]?.options).toEqual({
			highAccuracy: true,
			maximumAgeMs: 5000,
			timeoutMs: 10_000,
		});
		expect(h.results).toEqual([
			{
				requestId: "location-1",
				ok: true,
				position: {
					latitude: 52.5,
					longitude: 13.4,
					accuracy: 12,
					altitude: null,
					altitudeAccuracy: null,
					speed: null,
					heading: null,
					timestamp: 1_700_000_000_000,
				},
			},
		]);
	});

	test("refuses without the grant, off screen, with bad options and while busy", async () => {
		const pending: Array<() => void> = [];
		const h = harness({
			locate: (_, signal) =>
				new Promise((resolve, reject) => {
					pending.push(() => resolve(FIX));
					signal.addEventListener("abort", () =>
						reject(new DeviceError("cancelled", "ended")),
					);
				}),
		});
		h.request("hidden");
		h.location.setVisible(true);
		h.request("bad", { timeoutMs: 5 });
		h.request("first");
		h.request("second");
		h.setEnabled(false);
		h.request("revoked");
		await tick();
		expect(codes(h.results)).toEqual([
			"paused",
			"invalid",
			"busy",
			"not-granted",
		]);
		pending[0]?.();
		await tick();
		expect(h.results.at(-1)).toMatchObject({ requestId: "first", ok: true });
	});

	test("leaving the screen aborts the running request", async () => {
		let aborted = false;
		const h = harness({
			locate: (_, signal) =>
				new Promise((_resolve, reject) => {
					signal.addEventListener("abort", () => {
						aborted = true;
						reject(new DeviceError("cancelled", "ended"));
					});
				}),
		});
		h.location.setVisible(true);
		h.request("location-1");
		h.location.setVisible(false);
		await tick();
		expect(aborted).toBe(true);
		expect(codes(h.results)).toEqual(["paused"]);
	});

	test("a widget cancel stops the reader without an answer; revoke answers", async () => {
		const signals: AbortSignal[] = [];
		const h = harness({
			locate: (_, signal) => {
				signals.push(signal);
				return new Promise(() => {});
			},
		});
		h.location.setVisible(true);
		h.request("location-1");
		h.cancel("other");
		expect(signals[0]?.aborted).toBe(false);
		h.cancel("location-1");
		expect(signals[0]?.aborted).toBe(true);
		h.request("location-2");
		h.location.revoke();
		h.request("location-3");
		h.location.dispose();
		h.request("location-4");
		await tick();
		expect(h.results.map((result) => result.requestId)).toEqual(["location-2"]);
		expect(codes(h.results)).toEqual(["not-granted"]);
		expect(signals.length).toBe(3);
		expect(signals.every((signal) => signal.aborted)).toBe(true);
	});

	test("maps reader failures to widget codes", async () => {
		expect(locationErrorCode(new DeviceError("permission_denied", "x"))).toBe(
			"denied",
		);
		expect(locationErrorCode(new DeviceError("foreground_required", "x"))).toBe(
			"paused",
		);
		expect(locationErrorCode(new DeviceError("timeout", "x"))).toBe("timeout");
		expect(
			locationErrorCode(new DeviceError("position_unavailable", "x")),
		).toBe("unavailable");
		expect(locationErrorCode(new Error("boom"))).toBe("unavailable");

		const h = harness({
			locate: async () => {
				throw new DeviceError(
					"permission_denied",
					"Location permission was denied",
				);
			},
		});
		h.location.setVisible(true);
		h.request("location-1");
		await tick();
		expect(h.results).toEqual([
			{
				requestId: "location-1",
				ok: false,
				error: {
					code: "denied",
					message: "The viewer did not allow location access",
				},
			},
		]);
	});
});
