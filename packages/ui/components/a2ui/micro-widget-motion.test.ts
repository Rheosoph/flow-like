import { describe, expect, test } from "bun:test";
import {
	type FlwEnvelope,
	type WidgetMotionSample,
	type WidgetMotionStatus,
	createEnvelope,
} from "@flow-like/widget-sdk";
import {
	MICRO_WIDGET_MOTION_UNAVAILABLE_AFTER_MS,
	type MotionPermission,
	createMicroWidgetMotion,
} from "./micro-widget-motion";

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

function harness(
	options: {
		enabled?: boolean;
		answers?: MotionPermission[];
		supported?: boolean;
	} = {},
) {
	const target = new EventTarget();
	const listeners = { count: 0 };
	const add = target.addEventListener.bind(target);
	const remove = target.removeEventListener.bind(target);
	const counted = {
		addEventListener: (type: string, listener: (event: Event) => void) => {
			listeners.count++;
			add(type, listener);
		},
		removeEventListener: (type: string, listener: (event: Event) => void) => {
			listeners.count--;
			remove(type, listener);
		},
	};
	const states: WidgetMotionStatus[] = [];
	const samples: WidgetMotionSample[] = [];
	const prompts: boolean[] = [];
	const timeouts: { ms: number; run: () => void; live: boolean }[] = [];
	const answers = [...(options.answers ?? ["granted"])];
	let asked = 0;
	let editing = false;
	let clock = 1_000;
	const run = (pick: (ms: number) => boolean) => {
		for (const entry of timeouts.filter((t) => t.live && pick(t.ms))) {
			entry.live = false;
			entry.run();
		}
	};
	const motion = createMicroWidgetMotion({
		enabled: () => options.enabled ?? true,
		state: (status) => states.push(status),
		sample: (sample) => samples.push(sample),
		prompt: (open) => prompts.push(open),
		target: counted,
		supported: () => options.supported ?? true,
		requestPermission: async () => {
			asked++;
			return answers.shift() ?? "granted";
		},
		screenAngle: () => 90,
		editingElsewhere: () => editing,
		now: () => clock,
		after: (ms, run) => {
			const entry = { ms, run, live: true };
			timeouts.push(entry);
			return () => {
				entry.live = false;
			};
		},
	});
	const send = (type: "motion:start" | "motion:stop", payload: unknown) =>
		motion.handle(
			createEnvelope(type, payload as never, "n", "i") as FlwEnvelope,
		);
	return {
		motion,
		listeners,
		states,
		samples,
		prompts,
		start: (rateHz = 20) => send("motion:start", { rateHz }),
		stop: () => send("motion:stop", {}),
		orient: (alpha: number | null, beta: number | null, gamma: number | null) =>
			target.dispatchEvent(
				Object.assign(new Event("deviceorientation"), { alpha, beta, gamma }),
			),
		accelerate: (x: number, y: number, z: number) =>
			target.dispatchEvent(
				Object.assign(new Event("devicemotion"), {
					accelerationIncludingGravity: { x, y, z },
				}),
			),
		advance: (ms: number) => {
			clock += ms;
		},
		/** Runs the pending trailing send. */
		flush: () => run((ms) => ms < MICRO_WIDGET_MOTION_UNAVAILABLE_AFTER_MS),
		expire: () => run((ms) => ms >= MICRO_WIDGET_MOTION_UNAVAILABLE_AFTER_MS),
		trailing: () =>
			timeouts
				.filter(
					(entry) =>
						entry.live && entry.ms < MICRO_WIDGET_MOTION_UNAVAILABLE_AFTER_MS,
				)
				.map((entry) => Math.round(entry.ms)),
		asked: () => asked,
		setEditing: (value: boolean) => {
			editing = value;
		},
	};
}

describe("micro widget motion", () => {
	test("without the capability the device is never asked", async () => {
		const h = harness({ enabled: false });
		h.motion.setVisible(true);
		h.start();
		await tick();
		expect(h.asked()).toBe(0);
		expect(h.listeners.count).toBe(0);
		expect(h.states).toEqual(["denied"]);
	});

	test("sends each rounded reading as it arrives, at most at the asked rate", async () => {
		const h = harness();
		h.start(500);
		await tick();
		expect(h.states).toEqual(["starting", "paused"]);
		expect(h.listeners.count).toBe(0);
		h.motion.setVisible(true);
		expect(h.listeners.count).toBe(2);
		h.orient(10.04, -45.06, 3.33);
		expect(h.states.at(-1)).toBe("active");
		expect(h.samples).toEqual([
			{
				alpha: 10,
				beta: -45.1,
				gamma: 3.3,
				accelerationIncludingGravity: null,
				screenAngle: 90,
			},
		]);
		h.advance(5);
		h.accelerate(0.123, 9.81, -0.04);
		h.advance(4);
		h.orient(11, -45, 3);
		expect(h.samples.length).toBe(1);
		expect(h.trailing()).toEqual([12]);
		h.advance(8);
		h.flush();
		expect(h.samples[1]).toEqual({
			alpha: 11,
			beta: -45,
			gamma: 3,
			accelerationIncludingGravity: { x: 0.1, y: 9.8, z: 0 },
			screenAngle: 90,
		});
		expect(Object.is(h.samples[1]?.accelerationIncludingGravity?.z, 0)).toBe(
			true,
		);
		h.flush();
		expect(h.samples.length).toBe(2);
		h.advance(20);
		h.orient(12, -45, 3);
		expect(h.samples.length).toBe(3);
		expect(h.trailing()).toEqual([]);
	});

	test("typing in another field holds readings back", async () => {
		const h = harness();
		h.motion.setVisible(true);
		h.start();
		await tick();
		h.setEditing(true);
		h.orient(1, 2, 3);
		expect(h.samples.length).toBe(0);
		h.setEditing(false);
		h.advance(10);
		h.orient(1, 2, 4);
		expect(h.samples.length).toBe(1);
	});

	test("off screen pauses and detaches the sensors", async () => {
		const h = harness();
		h.motion.setVisible(true);
		h.start();
		await tick();
		h.orient(1, 2, 3);
		h.orient(1, 2, 4);
		expect(h.trailing().length).toBe(1);
		h.motion.setVisible(false);
		expect(h.listeners.count).toBe(0);
		expect(h.trailing()).toEqual([]);
		expect(h.states.at(-1)).toBe("paused");
		h.motion.setVisible(true);
		expect(h.listeners.count).toBe(2);
		expect(h.states.at(-1)).toBe("starting");
	});

	test("no readings within the wait report unavailable; empty readings do not count", async () => {
		const h = harness();
		h.motion.setVisible(true);
		h.start();
		await tick();
		h.orient(null, null, null);
		h.expire();
		expect(h.states.at(-1)).toBe("unavailable");
		expect(MICRO_WIDGET_MOTION_UNAVAILABLE_AFTER_MS).toBeGreaterThan(0);
		h.orient(0, 1, 2);
		expect(h.states.at(-1)).toBe("active");
	});

	test("a platform that needs a tap shows Allow, and the tap asks again", async () => {
		const h = harness({ answers: ["gesture", "granted"] });
		h.motion.setVisible(true);
		h.start();
		await tick();
		expect(h.prompts).toEqual([true]);
		expect(h.states.at(-1)).toBe("permission");
		expect(h.listeners.count).toBe(0);
		h.motion.authorize();
		await tick();
		expect(h.asked()).toBe(2);
		expect(h.prompts).toEqual([true, false]);
		expect(h.listeners.count).toBe(2);
	});

	test("declining sticks for the document", async () => {
		const h = harness({ answers: ["gesture"] });
		h.start();
		await tick();
		h.motion.decline();
		expect(h.prompts).toEqual([true, false]);
		expect(h.states.at(-1)).toBe("denied");
		h.stop();
		h.start();
		await tick();
		expect(h.asked()).toBe(1);
		expect(h.states.at(-1)).toBe("denied");
	});

	test("a stop while the permission is pending drops the late answer", async () => {
		const h = harness();
		h.motion.setVisible(true);
		h.start();
		h.stop();
		await tick();
		expect(h.listeners.count).toBe(0);
		expect(h.states).toEqual(["starting", "idle"]);
	});

	test("every start answers with the current state", async () => {
		const h = harness();
		h.motion.setVisible(true);
		h.start();
		await tick();
		h.orient(1, 2, 3);
		const before = h.states.length;
		h.start(10);
		expect(h.states.slice(before)).toEqual(["active"]);
		h.advance(40);
		h.orient(4, 5, 6);
		expect(h.trailing()).toEqual([60]);
	});

	test("unsupported engines, revoke and dispose", async () => {
		const unsupported = harness({ supported: false });
		unsupported.start();
		expect(unsupported.states).toEqual(["unavailable"]);
		expect(unsupported.asked()).toBe(0);

		const h = harness();
		h.motion.setVisible(true);
		h.start();
		await tick();
		h.motion.revoke();
		expect(h.listeners.count).toBe(0);
		expect(h.states.at(-1)).toBe("denied");
		h.start();
		h.motion.dispose();
		const after = h.states.length;
		h.start();
		await tick();
		expect(h.states.length).toBe(after);
		expect(h.listeners.count).toBe(0);
	});
});
