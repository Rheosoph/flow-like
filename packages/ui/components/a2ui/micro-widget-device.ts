import {
	type DeviceRequestPayload,
	type DeviceResultPayload,
	type FlwEnvelope,
	MAX_WIDGET_COPY_BYTES,
	MAX_WIDGET_SHARE_CHARS,
	WIDGET_HAPTICS,
	type WidgetDeviceState,
	type WidgetDeviceSupport,
	type WidgetHaptic,
	type WidgetRequestErrorCode,
	type WidgetShareData,
} from "@flow-like/widget-sdk";
import {
	executeDeviceCommand,
	nativeDeviceAdapterRegistered,
} from "../../lib/device-bridge";

/** `widget`: the viewer just tapped in this widget's frame; `page`: somewhere else on the page. */
export type FrameActivation = "widget" | "page" | null;

interface UserActivationState {
	readonly isActive: boolean;
	readonly hasBeenActive: boolean;
}

const userActivation = () =>
	(globalThis.navigator as { userActivation?: UserActivationState } | undefined)
		?.userActivation;

/**
 * A tap in a child frame activates the host too, so the host tells this
 * widget's taps apart by the frame holding focus. Without the User Activation
 * API a focused frame counts as just tapped.
 */
export function frameActivation(
	frame: Element | null | undefined,
): FrameActivation {
	const focused = !!frame && frame.ownerDocument.activeElement === frame;
	const activation = userActivation();
	if (!activation) return focused ? "widget" : null;
	if (!activation.isActive) return null;
	return focused ? "widget" : "page";
}

export function pageHasBeenTapped(): boolean {
	return userActivation()?.hasBeenActive ?? true;
}

/** Whether any part of `element` lies inside the window of a shown document. */
export function elementInViewport(
	element: Element | null | undefined,
): boolean {
	const view = element?.ownerDocument.defaultView;
	if (!element || !view || element.ownerDocument.visibilityState === "hidden")
		return false;
	const rect = element.getBoundingClientRect();
	return (
		rect.width > 0 &&
		rect.height > 0 &&
		rect.bottom > 0 &&
		rect.right > 0 &&
		rect.top < view.innerHeight &&
		rect.left < view.innerWidth
	);
}

export interface WakeLockHandle {
	release(): Promise<void>;
	/** The system let go of the lock, for example when the document was hidden. */
	onRelease(listener: () => void): void;
}

export interface MicroWidgetDevicePlatform {
	copyText(text: string): Promise<void>;
	share(data: WidgetShareData): Promise<void>;
	/** Resolves true when the widget now fills the screen. */
	enterFullscreen(): Promise<boolean>;
	exitFullscreen(): Promise<void>;
	/** Calls back when the platform's full screen ends, for example on Esc. */
	onFullscreenExit(listener: () => void): () => void;
	requestWakeLock(): Promise<WakeLockHandle>;
	vibrate(pattern: number[]): void;
}

export const HAPTIC_PATTERNS: Readonly<Record<WidgetHaptic, number[]>> = {
	selection: [8],
	light: [12],
	medium: [20],
	heavy: [35],
	success: [15, 60, 25],
	warning: [25, 80, 25],
	error: [40, 50, 40, 50, 40],
};

export const MIN_HAPTIC_GAP_MS = 50;

const DEVICE_MESSAGES: Readonly<
	Partial<Record<WidgetRequestErrorCode, string>>
> = {
	unsupported: "This is unavailable here",
	invalid: "The request is not valid",
	paused: "The widget is not on screen",
	"needs-tap": "Call this right after the viewer tapped in the widget",
	denied: "The system did not allow this",
	cancelled: "The viewer cancelled",
	busy: "The screen is already being kept on",
	failed: "The host could not do this",
};

const errorName = (error: unknown) =>
	error instanceof Error || error instanceof DOMException ? error.name : "";

export function microWidgetDeviceSupport(
	preview: boolean,
	nav: Navigator | undefined = globalThis.navigator,
): WidgetDeviceSupport {
	return {
		clipboard:
			!preview &&
			(nativeDeviceAdapterRegistered() ||
				typeof nav?.clipboard?.writeText === "function"),
		share: !preview && typeof nav?.share === "function",
		fullscreen: true,
		wakeLock: !!nav && "wakeLock" in nav,
		haptics: typeof nav?.vibrate === "function",
	};
}

function shareData(value: unknown): WidgetShareData | null {
	if (!value || typeof value !== "object") return null;
	const { title, text, url } = value as Record<string, unknown>;
	const fields = { title, text, url };
	const data: WidgetShareData = {};
	for (const [key, field] of Object.entries(fields)) {
		if (field === undefined || field === "") continue;
		if (typeof field !== "string" || field.length > MAX_WIDGET_SHARE_CHARS)
			return null;
		data[key as keyof WidgetShareData] = field;
	}
	if (!data.title && !data.text && !data.url) return null;
	if (data.url) {
		try {
			const { protocol } = new URL(data.url);
			if (protocol !== "https:" && protocol !== "http:") return null;
		} catch {
			return null;
		}
	}
	return data;
}

/** The browser's own copy, share, full screen, wake lock and vibration for one widget. */
export function browserDevicePlatform(context: {
	element: () => HTMLElement | null;
	appId: () => string | undefined;
}): MicroWidgetDevicePlatform {
	return {
		async copyText(text) {
			if (nativeDeviceAdapterRegistered()) {
				await executeDeviceCommand(
					"clipboard.write",
					{ format: "text", text },
					{ appId: context.appId() ?? "", userInitiated: true },
				);
				return;
			}
			await navigator.clipboard.writeText(text);
		},
		share: (data) => navigator.share(data),
		async enterFullscreen() {
			const element = context.element();
			if (
				!element ||
				!document.fullscreenEnabled ||
				typeof element.requestFullscreen !== "function"
			)
				return false;
			try {
				await element.requestFullscreen({ navigationUI: "hide" });
			} catch {
				return false;
			}
			return document.fullscreenElement === element;
		},
		async exitFullscreen() {
			const element = context.element();
			if (element && document.fullscreenElement === element)
				await document.exitFullscreen();
		},
		onFullscreenExit(listener) {
			const element = context.element();
			const changed = () => {
				if (document.fullscreenElement !== element) listener();
			};
			document.addEventListener("fullscreenchange", changed);
			return () => document.removeEventListener("fullscreenchange", changed);
		},
		async requestWakeLock() {
			const sentinel = await navigator.wakeLock.request("screen");
			return {
				release: () => sentinel.release(),
				onRelease: (listener) =>
					sentinel.addEventListener("release", listener, { once: true }),
			};
		},
		vibrate(pattern) {
			navigator.vibrate?.(pattern);
		},
	};
}

/**
 * Runs the tap-only device actions for one widget frame. None needs a
 * capability: each runs only while the widget is on screen and right after a
 * tap, copy and share only after a tap in this widget. Full screen and the
 * wake lock end when the widget leaves the screen; the wake lock comes back
 * when it returns.
 */
export function createMicroWidgetDevice(options: {
	support: () => WidgetDeviceSupport;
	activation: () => FrameActivation;
	/** The viewer has tapped the page at least once. */
	hasTapped: () => boolean;
	onScreen: () => boolean;
	/** Watches the widget while it is full screen or keeps the screen on. */
	watchScreen: (onChange: (onScreen: boolean) => void) => () => void;
	result: (payload: DeviceResultPayload) => void;
	state: (state: WidgetDeviceState) => void;
	/** The host fills its window with the widget where the platform has no full screen. */
	overlay: (on: boolean) => void;
	platform: MicroWidgetDevicePlatform;
	now?: () => number;
}) {
	const now = options.now ?? (() => performance.now());
	let disposed = false;
	let generation = 0;
	let pageActive = true;
	let screenVisible = true;
	let fullscreen: "native" | "overlay" | null = null;
	let stopFullscreenExit: (() => void) | null = null;
	let wantAwake = false;
	let lock: WakeLockHandle | null = null;
	let locking = false;
	let watcher: (() => void) | "starting" | null = null;
	let lastHaptic = Number.NEGATIVE_INFINITY;
	let reported: WidgetDeviceState = { fullscreen: false, awake: false };

	const shown = () => pageActive && screenVisible;

	function syncWatch() {
		const needed = !disposed && (fullscreen !== null || wantAwake);
		if (needed && watcher === null) {
			watcher = "starting";
			screenVisible = true;
			const stop = options.watchScreen(screenChanged);
			if (watcher === "starting") watcher = stop;
			else stop();
		} else if (!needed && watcher !== null) {
			const stop = watcher;
			watcher = null;
			if (stop !== "starting") stop();
		}
	}

	function changed() {
		syncWatch();
		const next = { fullscreen: fullscreen !== null, awake: lock !== null };
		if (
			disposed ||
			(next.fullscreen === reported.fullscreen && next.awake === reported.awake)
		)
			return;
		reported = next;
		options.state(next);
	}

	function leaveFullscreen() {
		const mode = fullscreen;
		if (!mode) return;
		fullscreen = null;
		stopFullscreenExit?.();
		stopFullscreenExit = null;
		if (mode === "overlay") options.overlay(false);
		else void options.platform.exitFullscreen().catch(() => {});
		changed();
	}

	async function enterFullscreen(): Promise<WidgetRequestErrorCode | null> {
		if (fullscreen) return null;
		const owner = generation;
		const native = await options.platform.enterFullscreen().catch(() => false);
		if (disposed || owner !== generation) {
			if (native) void options.platform.exitFullscreen().catch(() => {});
			return "cancelled";
		}
		if (fullscreen) return null;
		if (native) {
			fullscreen = "native";
			stopFullscreenExit = options.platform.onFullscreenExit(() => {
				if (fullscreen !== "native") return;
				stopFullscreenExit?.();
				stopFullscreenExit = null;
				fullscreen = null;
				changed();
			});
		} else {
			fullscreen = "overlay";
			options.overlay(true);
		}
		changed();
		return null;
	}

	function releaseLock() {
		const handle = lock;
		lock = null;
		if (handle) void handle.release().catch(() => {});
	}

	async function acquireLock(): Promise<WidgetRequestErrorCode | null> {
		if (lock) return null;
		if (locking) return "busy";
		locking = true;
		const owner = generation;
		try {
			const handle = await options.platform.requestWakeLock();
			if (disposed || owner !== generation || !wantAwake || !shown()) {
				void handle.release().catch(() => {});
				return disposed || owner !== generation
					? "cancelled"
					: wantAwake
						? "paused"
						: null;
			}
			lock = handle;
			handle.onRelease(() => {
				if (lock !== handle) return;
				lock = null;
				changed();
			});
			changed();
			return null;
		} catch (error) {
			if (owner !== generation) return "cancelled";
			wantAwake = false;
			changed();
			return errorName(error) === "NotAllowedError" ? "denied" : "failed";
		} finally {
			locking = false;
		}
	}

	function apply() {
		if (disposed) return;
		if (!shown()) {
			leaveFullscreen();
			releaseLock();
		} else if (wantAwake && !lock && !locking) void acquireLock();
		changed();
	}

	function screenChanged(visible: boolean) {
		screenVisible = visible;
		apply();
	}

	function tapGate(needed: "widget" | "page"): WidgetRequestErrorCode | null {
		if (!pageActive || !options.onScreen()) return "paused";
		const activation = options.activation();
		if (activation === null || (needed === "widget" && activation !== "widget"))
			return "needs-tap";
		return null;
	}

	async function run(
		payload: DeviceRequestPayload,
	): Promise<WidgetRequestErrorCode | null> {
		const support = options.support();
		switch (payload.action) {
			case "copyText": {
				if (!support.clipboard) return "unsupported";
				if (
					typeof payload.text !== "string" ||
					new TextEncoder().encode(payload.text).byteLength >
						MAX_WIDGET_COPY_BYTES
				)
					return "invalid";
				const gate = tapGate("widget");
				if (gate) return gate;
				try {
					await options.platform.copyText(payload.text);
					return null;
				} catch (error) {
					return errorName(error) === "NotAllowedError"
						? "needs-tap"
						: "failed";
				}
			}
			case "share": {
				if (!support.share) return "unsupported";
				const data = shareData(payload.data);
				if (!data) return "invalid";
				const gate = tapGate("widget");
				if (gate) return gate;
				try {
					await options.platform.share(data);
					return null;
				} catch (error) {
					const name = errorName(error);
					if (name === "AbortError") return "cancelled";
					if (name === "NotAllowedError") return "needs-tap";
					if (name === "TypeError" || name === "DataError") return "invalid";
					return "failed";
				}
			}
			case "fullscreen": {
				if (!support.fullscreen) return "unsupported";
				if (payload.on !== true) {
					leaveFullscreen();
					return null;
				}
				return tapGate("page") ?? enterFullscreen();
			}
			case "wakeLock": {
				if (!support.wakeLock) return "unsupported";
				if (payload.on !== true) {
					wantAwake = false;
					releaseLock();
					changed();
					return null;
				}
				const gate = tapGate("page");
				if (gate) return gate;
				wantAwake = true;
				changed();
				return acquireLock();
			}
			default:
				return "invalid";
		}
	}

	function haptic(kind: unknown) {
		if (
			!options.support().haptics ||
			!WIDGET_HAPTICS.includes(kind as WidgetHaptic) ||
			!options.hasTapped() ||
			!pageActive ||
			!options.onScreen()
		)
			return;
		const at = now();
		if (at - lastHaptic < MIN_HAPTIC_GAP_MS) return;
		lastHaptic = at;
		options.platform.vibrate(HAPTIC_PATTERNS[kind as WidgetHaptic]);
	}

	function clear() {
		generation++;
		wantAwake = false;
		leaveFullscreen();
		releaseLock();
		changed();
	}

	return {
		handle(envelope: FlwEnvelope) {
			if (disposed || envelope.type !== "device:request") return;
			const payload = envelope.payload as DeviceRequestPayload | null;
			if (
				typeof payload?.requestId !== "string" ||
				typeof payload.action !== "string"
			)
				return;
			if (payload.action === "haptic") {
				haptic(payload.kind);
				return;
			}
			const owner = generation;
			const { requestId } = payload;
			void run(payload).then((code) => {
				if (disposed || owner !== generation) return;
				options.result(
					code
						? {
								requestId,
								ok: false,
								error: { code, message: DEVICE_MESSAGES[code] ?? code },
							}
						: { requestId, ok: true },
				);
			});
		},
		/** The viewer pressed the host's exit button. */
		exitFullscreen() {
			leaveFullscreen();
		},
		setPageActive(active: boolean) {
			if (pageActive === active) return;
			pageActive = active;
			apply();
		},
		/** The frame loaded a new document. */
		reset() {
			clear();
		},
		dispose() {
			if (disposed) return;
			clear();
			disposed = true;
			syncWatch();
		},
	};
}
