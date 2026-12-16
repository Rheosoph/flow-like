import { describe, expect, test } from "bun:test";
import {
	type DeviceResultPayload,
	type FlwEnvelope,
	type WidgetDeviceState,
	type WidgetDeviceSupport,
	createEnvelope,
} from "@flow-like/widget-sdk";
import {
	type FrameActivation,
	HAPTIC_PATTERNS,
	MIN_HAPTIC_GAP_MS,
	type MicroWidgetDevicePlatform,
	type WakeLockHandle,
	createMicroWidgetDevice,
	frameActivation,
} from "./micro-widget-device";

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

const SUPPORT: WidgetDeviceSupport = {
	clipboard: true,
	share: true,
	fullscreen: true,
	wakeLock: true,
	haptics: true,
};

const named = (name: string) =>
	Object.assign(new Error(name), { name }) as Error;

function harness(
	options: {
		support?: Partial<WidgetDeviceSupport>;
		nativeFullscreen?: boolean;
		share?: () => Promise<void>;
		wakeLock?: () => Promise<WakeLockHandle>;
	} = {},
) {
	const results: DeviceResultPayload[] = [];
	const states: WidgetDeviceState[] = [];
	const overlays: boolean[] = [];
	const copied: string[] = [];
	const shared: unknown[] = [];
	const vibrations: number[][] = [];
	const locks: { released: boolean; drop: () => void }[] = [];
	const watchers: { onChange: (visible: boolean) => void; live: boolean }[] =
		[];
	let activation: FrameActivation = "widget";
	let onScreen = true;
	let tapped = true;
	let clock = 1_000;
	let exitNative: (() => void) | null = null;
	let nativeExits = 0;
	const platform: MicroWidgetDevicePlatform = {
		copyText: async (text) => {
			copied.push(text);
		},
		share:
			options.share ??
			(async (data) => {
				shared.push(data);
			}),
		enterFullscreen: async () => options.nativeFullscreen ?? false,
		exitFullscreen: async () => {
			nativeExits++;
		},
		onFullscreenExit: (listener) => {
			exitNative = listener;
			return () => {
				exitNative = null;
			};
		},
		requestWakeLock:
			options.wakeLock ??
			(async () => {
				let onRelease = () => {};
				const lock = {
					released: false,
					drop: () => onRelease(),
				};
				locks.push(lock);
				return {
					release: async () => {
						lock.released = true;
					},
					onRelease: (listener) => {
						onRelease = listener;
					},
				};
			}),
		vibrate: (pattern) => vibrations.push(pattern),
	};
	const device = createMicroWidgetDevice({
		support: () => ({ ...SUPPORT, ...options.support }),
		activation: () => activation,
		hasTapped: () => tapped,
		onScreen: () => onScreen,
		watchScreen: (onChange) => {
			const watcher = { onChange, live: true };
			watchers.push(watcher);
			return () => {
				watcher.live = false;
			};
		},
		result: (payload) => results.push(payload),
		state: (state) => states.push(state),
		overlay: (on) => overlays.push(on),
		platform,
		now: () => clock,
	});
	let id = 0;
	const send = async (request: Record<string, unknown>) => {
		const requestId = `device-${++id}`;
		device.handle(
			createEnvelope(
				"device:request",
				{ requestId, ...request } as never,
				"n",
				"i",
			) as FlwEnvelope,
		);
		await tick();
		return results.find((result) => result.requestId === requestId);
	};
	return {
		device,
		results,
		states,
		overlays,
		copied,
		shared,
		vibrations,
		locks,
		send,
		code: async (request: Record<string, unknown>) => {
			const result = await send(request);
			return result?.ok ? "ok" : result?.error?.code;
		},
		liveWatchers: () => watchers.filter((watcher) => watcher.live),
		setActivation: (value: FrameActivation) => {
			activation = value;
		},
		setOnScreen: (value: boolean) => {
			onScreen = value;
		},
		setTapped: (value: boolean) => {
			tapped = value;
		},
		advance: (ms: number) => {
			clock += ms;
		},
		exitNative: () => exitNative?.(),
		nativeExits: () => nativeExits,
	};
}

describe("micro widget device actions", () => {
	test("copy and share need a tap in this widget while on screen", async () => {
		const h = harness();
		expect(await h.code({ action: "copyText", text: "hello" })).toBe("ok");
		expect(h.copied).toEqual(["hello"]);
		h.setActivation("page");
		expect(await h.code({ action: "copyText", text: "x" })).toBe("needs-tap");
		expect(
			await h.code({ action: "share", data: { url: "https://flow-like.com" } }),
		).toBe("needs-tap");
		h.setActivation(null);
		expect(await h.code({ action: "copyText", text: "x" })).toBe("needs-tap");
		h.setActivation("widget");
		h.setOnScreen(false);
		expect(await h.code({ action: "copyText", text: "x" })).toBe("paused");
		h.setOnScreen(true);
		expect(
			await h.code({
				action: "share",
				data: { title: "Score", url: "https://flow-like.com", extra: 1 },
			}),
		).toBe("ok");
		expect(h.shared).toEqual([
			{ title: "Score", url: "https://flow-like.com" },
		]);
		expect(h.copied).toEqual(["hello"]);
	});

	test("rejects bad input and what the host cannot do", async () => {
		const h = harness({ support: { share: false } });
		expect(await h.code({ action: "share", data: { text: "x" } })).toBe(
			"unsupported",
		);
		expect(await h.code({ action: "copyText", text: 5 })).toBe("invalid");
		expect(
			await h.code({ action: "copyText", text: "x".repeat(1024 * 1024 + 1) }),
		).toBe("invalid");
		expect(await h.code({ action: "launch" })).toBe("invalid");

		const sharing = harness();
		for (const data of [
			{},
			{ url: "javascript:alert(1)" },
			{ text: "x".repeat(5000) },
			"text",
		])
			expect(await sharing.code({ action: "share", data })).toBe("invalid");
		expect(sharing.shared).toEqual([]);
	});

	test("a closed share sheet is cancelled, a refused one needs a tap", async () => {
		let failure = named("AbortError");
		const h = harness({
			share: async () => {
				throw failure;
			},
		});
		expect(await h.code({ action: "share", data: { text: "x" } })).toBe(
			"cancelled",
		);
		failure = named("NotAllowedError");
		expect(await h.code({ action: "share", data: { text: "x" } })).toBe(
			"needs-tap",
		);
	});

	test("full screen falls back to the host overlay and ends when the widget leaves", async () => {
		const h = harness();
		h.setActivation(null);
		expect(await h.code({ action: "fullscreen", on: true })).toBe("needs-tap");
		h.setActivation("page");
		expect(await h.code({ action: "fullscreen", on: true })).toBe("ok");
		expect(h.overlays).toEqual([true]);
		expect(h.states).toEqual([{ fullscreen: true, awake: false }]);
		expect(h.liveWatchers().length).toBe(1);
		h.liveWatchers()[0]?.onChange(false);
		expect(h.overlays).toEqual([true, false]);
		expect(h.states.at(-1)).toEqual({ fullscreen: false, awake: false });
		expect(h.liveWatchers().length).toBe(0);

		h.setActivation(null);
		expect(await h.code({ action: "fullscreen", on: false })).toBe("ok");
		h.setActivation("page");
		await h.code({ action: "fullscreen", on: true });
		h.device.exitFullscreen();
		expect(h.overlays).toEqual([true, false, true, false]);
	});

	test("native full screen follows the platform's own exit", async () => {
		const h = harness({ nativeFullscreen: true });
		expect(await h.code({ action: "fullscreen", on: true })).toBe("ok");
		expect(h.overlays).toEqual([]);
		h.exitNative();
		expect(h.states).toEqual([
			{ fullscreen: true, awake: false },
			{ fullscreen: false, awake: false },
		]);
		await h.code({ action: "fullscreen", on: true });
		h.device.setPageActive(false);
		expect(h.nativeExits()).toBe(1);
		expect(h.states.at(-1)).toEqual({ fullscreen: false, awake: false });
		expect(await h.code({ action: "fullscreen", on: true })).toBe("paused");
	});

	test("the wake lock is let go off screen and taken again on return", async () => {
		const h = harness();
		expect(await h.code({ action: "wakeLock", on: true })).toBe("ok");
		expect(h.states.at(-1)).toEqual({ fullscreen: false, awake: true });
		const watcher = h.liveWatchers()[0];
		watcher?.onChange(false);
		expect(h.locks[0]?.released).toBe(true);
		expect(h.states.at(-1)).toEqual({ fullscreen: false, awake: false });
		watcher?.onChange(true);
		await tick();
		expect(h.locks.length).toBe(2);
		expect(h.states.at(-1)).toEqual({ fullscreen: false, awake: true });

		h.locks[1]?.drop();
		expect(h.states.at(-1)).toEqual({ fullscreen: false, awake: false });
		h.device.setPageActive(false);
		h.device.setPageActive(true);
		await tick();
		expect(h.locks.length).toBe(3);

		h.setActivation(null);
		expect(await h.code({ action: "wakeLock", on: false })).toBe("ok");
		expect(h.locks[2]?.released).toBe(true);
		expect(h.liveWatchers().length).toBe(0);
		expect(h.states.at(-1)).toEqual({ fullscreen: false, awake: false });
	});

	test("a refused wake lock is reported and not retried", async () => {
		const h = harness({
			wakeLock: async () => {
				throw named("NotAllowedError");
			},
		});
		expect(await h.code({ action: "wakeLock", on: true })).toBe("denied");
		expect(h.liveWatchers().length).toBe(0);
		expect(h.states).toEqual([]);
	});

	test("haptics need an earlier tap and are spaced out", async () => {
		const h = harness();
		h.setTapped(false);
		await h.send({ action: "haptic", kind: "light" });
		h.setTapped(true);
		await h.send({ action: "haptic", kind: "success" });
		await h.send({ action: "haptic", kind: "light" });
		h.advance(MIN_HAPTIC_GAP_MS);
		await h.send({ action: "haptic", kind: "rumble" });
		await h.send({ action: "haptic", kind: "heavy" });
		h.setOnScreen(false);
		h.advance(MIN_HAPTIC_GAP_MS);
		await h.send({ action: "haptic", kind: "heavy" });
		expect(h.vibrations).toEqual([
			HAPTIC_PATTERNS.success,
			HAPTIC_PATTERNS.heavy,
		]);
		expect(h.results).toEqual([]);
	});

	test("a new document clears full screen and the wake lock and drops late answers", async () => {
		let resolveLock: ((handle: WakeLockHandle) => void) | null = null;
		const h = harness({
			wakeLock: () =>
				new Promise((resolve) => {
					resolveLock = resolve;
				}),
		});
		await h.code({ action: "fullscreen", on: true });
		h.device.handle(
			createEnvelope(
				"device:request",
				{ requestId: "late", action: "wakeLock", on: true } as never,
				"n",
				"i",
			) as FlwEnvelope,
		);
		h.device.reset();
		let released = false;
		(resolveLock as ((handle: WakeLockHandle) => void) | null)?.({
			release: async () => {
				released = true;
			},
			onRelease: () => {},
		});
		await tick();
		expect(released).toBe(true);
		expect(h.results.some((result) => result.requestId === "late")).toBe(false);
		expect(h.overlays).toEqual([true, false]);
		expect(h.states.at(-1)).toEqual({ fullscreen: false, awake: false });
		expect(h.liveWatchers().length).toBe(0);
	});

	test("frame activation tells this widget's taps from others", () => {
		const page: { activeElement: unknown } = { activeElement: null };
		const frame = { ownerDocument: page } as unknown as Element;
		const navigatorDescriptor = Object.getOwnPropertyDescriptor(
			globalThis,
			"navigator",
		);
		const set = (focused: Element | null, activation?: object) => {
			page.activeElement = focused;
			Object.defineProperty(globalThis, "navigator", {
				value: activation ? { userActivation: activation } : {},
				configurable: true,
			});
		};
		try {
			set(frame, { isActive: true, hasBeenActive: true });
			expect(frameActivation(frame)).toBe("widget");
			set(null, { isActive: true, hasBeenActive: true });
			expect(frameActivation(frame)).toBe("page");
			set(frame, { isActive: false, hasBeenActive: true });
			expect(frameActivation(frame)).toBeNull();
			set(frame);
			expect(frameActivation(frame)).toBe("widget");
			set(null);
			expect(frameActivation(frame)).toBeNull();
		} finally {
			if (navigatorDescriptor)
				Object.defineProperty(globalThis, "navigator", navigatorDescriptor);
			else Reflect.deleteProperty(globalThis, "navigator");
		}
	});
});
