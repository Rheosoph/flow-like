import {
	type FlwEnvelope,
	type MotionStartPayload,
	type WidgetMotionSample,
	type WidgetMotionStatus,
	type WidgetMotionVector,
	clampMotionRate,
} from "@flow-like/widget-sdk";

/** `gesture`: the platform asks only from a tap on the host itself. */
export type MotionPermission = "granted" | "denied" | "gesture";

export interface MotionSensorTarget {
	addEventListener(type: string, listener: (event: Event) => void): void;
	removeEventListener(type: string, listener: (event: Event) => void): void;
}

export const MICRO_WIDGET_MOTION_UNAVAILABLE_AFTER_MS = 3_000;

type PermissionRequester = { requestPermission?: () => Promise<string> };

/** WebKit asks for motion access through `DeviceOrientationEvent.requestPermission`; other engines need no prompt. */
export async function requestDeviceMotionPermission(): Promise<MotionPermission> {
	const requester =
		typeof DeviceOrientationEvent === "undefined"
			? undefined
			: (DeviceOrientationEvent as unknown as PermissionRequester);
	if (typeof requester?.requestPermission !== "function") return "granted";
	try {
		return (await requester.requestPermission()) === "granted"
			? "granted"
			: "denied";
	} catch {
		return "gesture";
	}
}

export function deviceMotionSupported(): boolean {
	return (
		typeof DeviceOrientationEvent !== "undefined" ||
		typeof DeviceMotionEvent !== "undefined"
	);
}

export function currentScreenAngle(): number {
	const legacy = (globalThis as { orientation?: unknown }).orientation;
	const angle =
		globalThis.screen?.orientation?.angle ??
		(typeof legacy === "number" ? legacy : 0);
	return ((angle % 360) + 360) % 360;
}

const NON_TEXT_INPUTS = new Set([
	"button",
	"checkbox",
	"color",
	"file",
	"hidden",
	"image",
	"radio",
	"range",
	"reset",
	"submit",
]);

/** Typing in a host field: motion readings could reveal the keys tapped on screen. */
export function editingOutsideWidget(): boolean {
	const element = globalThis.document?.activeElement as HTMLElement | null;
	if (!element) return false;
	if (element.isContentEditable || element.tagName === "TEXTAREA") return true;
	return (
		element.tagName === "INPUT" &&
		!NON_TEXT_INPUTS.has((element as HTMLInputElement).type)
	);
}

const round = (value: number | null | undefined): number | null =>
	typeof value === "number" && Number.isFinite(value)
		? Math.round(value * 10) / 10 || 0
		: null;

function vector(
	value: { x?: number | null; y?: number | null; z?: number | null } | null,
): WidgetMotionVector | null {
	if (!value) return null;
	const reading = { x: round(value.x), y: round(value.y), z: round(value.z) };
	return reading.x === null && reading.y === null && reading.z === null
		? null
		: reading;
}

/**
 * Reads device orientation and acceleration in the host document and relays
 * each new rounded reading to one widget frame as it arrives, no more often
 * than the rate it asked for. Readings flow only while the widget is on
 * screen; the platform permission is asked here, and from the host's own
 * Allow button where it needs a tap.
 */
export function createMicroWidgetMotion(options: {
	enabled: () => boolean;
	state: (status: WidgetMotionStatus) => void;
	sample: (sample: WidgetMotionSample) => void;
	/** The host shows its Allow button while true. */
	prompt: (open: boolean) => void;
	target?: MotionSensorTarget;
	supported?: () => boolean;
	requestPermission?: () => Promise<MotionPermission>;
	screenAngle?: () => number;
	editingElsewhere?: () => boolean;
	now?: () => number;
	after?: (ms: number, run: () => void) => () => void;
}) {
	const target = options.target ?? globalThis.window;
	const supported = options.supported ?? deviceMotionSupported;
	const requestPermission =
		options.requestPermission ?? requestDeviceMotionPermission;
	const screenAngle = options.screenAngle ?? currentScreenAngle;
	const editingElsewhere = options.editingElsewhere ?? editingOutsideWidget;
	const now = options.now ?? (() => performance.now());
	const after =
		options.after ??
		((ms, run) => {
			const id = setTimeout(run, ms);
			return () => clearTimeout(id);
		});

	let disposed = false;
	let visible = false;
	let rate: number | null = null;
	let permission: "unknown" | "asking" | "prompt" | MotionPermission =
		"unknown";
	let generation = 0;
	let status: WidgetMotionStatus | null = "idle";
	let listening = false;
	let stopTrailing: (() => void) | null = null;
	let stopWaiting: (() => void) | null = null;
	let lastSent = Number.NEGATIVE_INFINITY;
	let reading = false;
	let dirty = false;
	let orientation: Pick<WidgetMotionSample, "alpha" | "beta" | "gamma"> = {
		alpha: null,
		beta: null,
		gamma: null,
	};
	let acceleration: WidgetMotionVector | null = null;

	const report = (next: WidgetMotionStatus) => {
		if (disposed || status === next) return;
		status = next;
		options.state(next);
	};

	const flush = () => {
		if (!dirty || editingElsewhere()) return;
		dirty = false;
		lastSent = now();
		options.sample({
			...orientation,
			accelerationIncludingGravity: acceleration,
			screenAngle: screenAngle(),
		});
	};
	const pump = () => {
		if (stopTrailing || rate === null) return;
		const wait = lastSent + 1000 / rate - now();
		if (wait <= 0) {
			flush();
			return;
		}
		stopTrailing = after(wait, () => {
			stopTrailing = null;
			flush();
		});
	};
	const received = () => {
		dirty = true;
		if (!reading) {
			reading = true;
			stopWaiting?.();
			stopWaiting = null;
			report("active");
		}
		pump();
	};
	const onOrientation = (event: Event) => {
		const { alpha, beta, gamma } = event as DeviceOrientationEvent;
		const next = {
			alpha: round(alpha),
			beta: round(beta),
			gamma: round(gamma),
		};
		if (next.alpha === null && next.beta === null && next.gamma === null)
			return;
		orientation = next;
		received();
	};
	const onMotion = (event: Event) => {
		const next = vector(
			(event as DeviceMotionEvent).accelerationIncludingGravity,
		);
		if (!next) return;
		acceleration = next;
		received();
	};

	function detach() {
		stopTrailing?.();
		stopTrailing = null;
		stopWaiting?.();
		stopWaiting = null;
		if (!listening) return;
		listening = false;
		target?.removeEventListener("deviceorientation", onOrientation);
		target?.removeEventListener("devicemotion", onMotion);
	}

	function run() {
		if (disposed || rate === null || permission !== "granted") return;
		if (!visible) {
			detach();
			report("paused");
			return;
		}
		if (listening) {
			report(reading ? "active" : "starting");
			return;
		}
		listening = true;
		reading = false;
		dirty = false;
		lastSent = Number.NEGATIVE_INFINITY;
		target?.addEventListener("deviceorientation", onOrientation);
		target?.addEventListener("devicemotion", onMotion);
		report("starting");
		stopWaiting = after(MICRO_WIDGET_MOTION_UNAVAILABLE_AFTER_MS, () => {
			stopWaiting = null;
			if (!reading) report("unavailable");
		});
	}

	function settle(answer: MotionPermission, fromTap: boolean) {
		if (answer === "gesture" && !fromTap) {
			permission = "prompt";
			options.prompt(true);
			report("permission");
			return;
		}
		permission = answer === "granted" ? "granted" : "denied";
		options.prompt(false);
		if (permission === "denied") report("denied");
		else run();
	}

	async function ask(fromTap: boolean) {
		const owner = ++generation;
		permission = "asking";
		report("starting");
		const answer = await requestPermission().catch(
			(): MotionPermission => "denied",
		);
		if (disposed || owner !== generation || rate === null) return;
		settle(answer, fromTap);
	}

	function start(payload: MotionStartPayload) {
		// A start always answers with the current state, also when nothing changed.
		status = null;
		if (!options.enabled()) {
			report("denied");
			return;
		}
		rate = clampMotionRate(payload.rateHz);
		if (!supported()) report("unavailable");
		else if (permission === "unknown") void ask(false);
		else if (permission === "granted") run();
		else if (permission === "prompt") report("permission");
		else if (permission === "asking") report("starting");
		else report("denied");
	}

	function stop(next: WidgetMotionStatus) {
		generation++;
		rate = null;
		detach();
		if (permission === "prompt" || permission === "asking") {
			permission = "unknown";
			options.prompt(false);
		}
		report(next);
	}

	return {
		handle(envelope: FlwEnvelope) {
			if (disposed) return;
			if (envelope.type === "motion:stop") stop("idle");
			else if (envelope.type === "motion:start") {
				const payload = envelope.payload as MotionStartPayload | null;
				if (typeof payload?.rateHz === "number") start(payload);
			}
		},
		/** Whether the widget is on screen on a shown page of a visible document. */
		setVisible(next: boolean) {
			if (visible === next) return;
			visible = next;
			run();
		},
		/** The viewer tapped Allow on the host. */
		authorize() {
			if (disposed || permission !== "prompt" || rate === null) return;
			void ask(true);
		},
		/** The viewer turned the request down; it stays down for this document. */
		decline() {
			if (disposed || permission !== "prompt") return;
			generation++;
			settle("denied", true);
		},
		/** The frame loaded a new document: it has to ask again. */
		reset() {
			if (rate !== null) stop("idle");
		},
		revoke() {
			if (rate !== null) stop("denied");
		},
		dispose() {
			if (disposed) return;
			disposed = true;
			stop("idle");
		},
	};
}
