import { describe, expect, test } from "bun:test";
import { atom } from "nanostores";
import {
	type WidgetMotionSample,
	clampMotionRate,
	createWidgetMotionClient,
	isWidgetMotionSample,
} from "../src/motion";
import {
	type FlwEnvelope,
	type InitCapabilities,
	createEnvelope,
} from "../src/protocol";

const SAMPLE: WidgetMotionSample = {
	alpha: 12.3,
	beta: -4.5,
	gamma: 30,
	accelerationIncludingGravity: { x: 0.1, y: 9.8, z: null },
	screenAngle: 90,
};

function setup(capabilities: InitCapabilities = { motion: true }) {
	const messages: FlwEnvelope[] = [];
	const $capabilities = atom<InitCapabilities>(capabilities);
	const client = createWidgetMotionClient((type, payload) => {
		messages.push(createEnvelope(type, payload, "nonce", "instance"));
	}, $capabilities);
	const host = <T extends "motion:state" | "motion:sample">(
		type: T,
		payload: unknown,
	) =>
		client.handle(
			createEnvelope(
				type,
				payload as never,
				"nonce",
				"instance",
			) as FlwEnvelope,
		);
	return { client, messages, $capabilities, host };
}

describe("widget motion client", () => {
	test("the first listener starts the host at the highest asked rate and the last one stops it", () => {
		const { client, messages } = setup();
		const offSlow = client.motion.listen(() => {}, { rateHz: 5 });
		const offFast = client.motion.listen(() => {}, { rateHz: 500 });
		expect(messages.map((m) => [m.type, m.payload])).toEqual([
			["motion:start", { rateHz: 5 }],
			["motion:start", { rateHz: 60 }],
		]);
		expect(client.motion.$state.get().status).toBe("starting");
		offFast();
		expect(messages.at(-1)?.payload).toEqual({ rateHz: 5 });
		offSlow();
		offSlow();
		expect(messages.at(-1)?.type).toBe("motion:stop");
		expect(messages.length).toBe(4);
		expect(client.motion.$state.get().status).toBe("idle");
	});

	test("without the capability, in a preview or after a revoke nothing reaches the host", () => {
		for (const capabilities of [{}, { motion: true, preview: true }]) {
			const { client, messages } = setup(capabilities);
			client.motion.listen(() => {});
			expect(messages.length).toBe(0);
			expect(client.motion.$state.get().status).toBe("denied");
		}
		const { client, messages, $capabilities } = setup();
		client.motion.listen(() => {});
		$capabilities.set({});
		expect(messages.map((m) => m.type)).toEqual([
			"motion:start",
			"motion:stop",
		]);
		expect(client.motion.$state.get().status).toBe("denied");
		$capabilities.set({ motion: true });
		expect(messages.at(-1)?.type).toBe("motion:start");
	});

	test("delivers valid samples and host states only while started", () => {
		const { client, host } = setup();
		const received: WidgetMotionSample[] = [];
		host("motion:sample", SAMPLE);
		const off = client.motion.listen((sample) => received.push(sample));
		host("motion:state", { status: "active" });
		host("motion:sample", SAMPLE);
		host("motion:sample", { ...SAMPLE, beta: Number.NaN });
		host("motion:sample", {
			...SAMPLE,
			accelerationIncludingGravity: { x: "1" },
		});
		host("motion:state", { status: "hacked" });
		expect(received).toEqual([SAMPLE]);
		expect(client.motion.$state.get().status).toBe("active");
		off();
		host("motion:sample", SAMPLE);
		host("motion:state", { status: "active" });
		expect(received.length).toBe(1);
		expect(client.motion.$state.get().status).toBe("idle");
	});

	test("a throwing listener does not starve the others", () => {
		const { client, host } = setup();
		let calls = 0;
		const error = console.error;
		console.error = () => {};
		try {
			client.motion.listen(() => {
				throw new Error("boom");
			});
			client.motion.listen(() => calls++);
			host("motion:sample", SAMPLE);
		} finally {
			console.error = error;
		}
		expect(calls).toBe(1);
	});

	test("a new connection restarts on the next capabilities and dispose stops", () => {
		const { client, messages, $capabilities } = setup();
		client.motion.listen(() => {});
		client.reset();
		expect(client.motion.$state.get().status).toBe("starting");
		$capabilities.set({ motion: true });
		expect(messages.map((m) => m.type)).toEqual([
			"motion:start",
			"motion:start",
		]);
		client.dispose();
		expect(messages.at(-1)?.type).toBe("motion:stop");
		$capabilities.set({ motion: true });
		expect(client.motion.listen(() => {})).toBeInstanceOf(Function);
		expect(messages.length).toBe(3);
	});

	test("rates and samples are validated", () => {
		expect(clampMotionRate(undefined)).toBe(20);
		expect(clampMotionRate(Number.POSITIVE_INFINITY)).toBe(20);
		expect(clampMotionRate(0)).toBe(1);
		expect(clampMotionRate(12.6)).toBe(13);
		expect(isWidgetMotionSample(SAMPLE)).toBe(true);
		expect(
			isWidgetMotionSample({ ...SAMPLE, accelerationIncludingGravity: null }),
		).toBe(true);
		expect(isWidgetMotionSample({ ...SAMPLE, screenAngle: null })).toBe(false);
		expect(isWidgetMotionSample(null)).toBe(false);
	});
});
