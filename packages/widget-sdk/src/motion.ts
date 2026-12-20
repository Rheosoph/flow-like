import { type ReadableAtom, atom } from "nanostores";
import type {
	FlwEnvelope,
	FlwMessageType,
	FlwPayloadMap,
	InitCapabilities,
} from "./protocol";

export const WIDGET_MOTION_DEFAULT_RATE_HZ = 20;
export const WIDGET_MOTION_MAX_RATE_HZ = 60;

export type WidgetMotionStatus =
	/** No listener asked for readings. */
	| "idle"
	/** The host is starting the sensors. */
	| "starting"
	/** The viewer has to tap Allow on the host before readings start. */
	| "permission"
	| "active"
	/** The widget is off screen, its page is in the background, or the app is hidden. */
	| "paused"
	/** The device reported no readings: no sensors, or a desktop. */
	| "unavailable"
	/** Not granted to this widget, or the viewer or the system refused. */
	| "denied";

export const WIDGET_MOTION_STATUSES: readonly WidgetMotionStatus[] = [
	"idle",
	"starting",
	"permission",
	"active",
	"paused",
	"unavailable",
	"denied",
];

export interface WidgetMotionState {
	status: WidgetMotionStatus;
}

export interface WidgetMotionVector {
	x: number | null;
	y: number | null;
	z: number | null;
}

/** One reading in device axes, rounded to 0.1° and 0.1 m/s². */
export interface WidgetMotionSample {
	/** Rotation around the axis out of the screen, 0 to 360°. */
	alpha: number | null;
	/** Front-to-back tilt, −180 to 180°. */
	beta: number | null;
	/** Left-to-right tilt, −90 to 90°. */
	gamma: number | null;
	/** Acceleration including gravity in m/s²; tilt for devices without a gyroscope. */
	accelerationIncludingGravity: WidgetMotionVector | null;
	/** Screen rotation (0, 90, 180 or 270°): beta and gamma stay in device axes, so remap them in landscape. */
	screenAngle: number;
}

export interface MotionStartPayload {
	rateHz: number;
}

export interface WidgetMotionOptions {
	/** Readings per second at most, 1 to 60; default 20. The host forwards each new reading as it arrives, at the highest rate any listener asked for. */
	rateHz?: number;
}

export type WidgetMotionListener = (sample: WidgetMotionSample) => void;

export interface WidgetMotion {
	readonly $state: ReadableAtom<WidgetMotionState>;
	/** Receives readings while the widget is on screen; needs the `motion` capability. Returns the unsubscribe. */
	listen(
		listener: WidgetMotionListener,
		options?: WidgetMotionOptions,
	): () => void;
}

export function clampMotionRate(rateHz: number | undefined): number {
	const rate = rateHz ?? WIDGET_MOTION_DEFAULT_RATE_HZ;
	if (!Number.isFinite(rate)) return WIDGET_MOTION_DEFAULT_RATE_HZ;
	return Math.round(Math.max(1, Math.min(WIDGET_MOTION_MAX_RATE_HZ, rate)));
}

const isReading = (value: unknown): value is number | null =>
	value === null || (typeof value === "number" && Number.isFinite(value));

function isVector(value: unknown): value is WidgetMotionVector | null {
	if (value === null) return true;
	if (typeof value !== "object") return false;
	const vector = value as Record<string, unknown>;
	return isReading(vector.x) && isReading(vector.y) && isReading(vector.z);
}

export function isWidgetMotionSample(
	value: unknown,
): value is WidgetMotionSample {
	if (typeof value !== "object" || value === null) return false;
	const sample = value as Record<string, unknown>;
	return (
		isReading(sample.alpha) &&
		isReading(sample.beta) &&
		isReading(sample.gamma) &&
		isVector(sample.accelerationIncludingGravity) &&
		typeof sample.screenAngle === "number" &&
		Number.isFinite(sample.screenAngle)
	);
}

export function createWidgetMotionClient(
	post: <T extends FlwMessageType>(type: T, payload: FlwPayloadMap[T]) => void,
	$capabilities: ReadableAtom<InitCapabilities>,
) {
	const $state = atom<WidgetMotionState>({ status: "idle" });
	const listeners = new Map<
		symbol,
		{ listener: WidgetMotionListener; rateHz: number }
	>();
	let requested: number | null = null;
	let disposed = false;

	const granted = () => {
		const capabilities = $capabilities.get();
		return capabilities.motion === true && capabilities.preview !== true;
	};
	const setStatus = (status: WidgetMotionStatus) => {
		if ($state.get().status !== status) $state.set({ status });
	};

	function sync() {
		if (disposed) return;
		const allowed = granted();
		const rate =
			allowed && listeners.size > 0
				? Math.max(...[...listeners.values()].map((entry) => entry.rateHz))
				: null;
		const previous = requested;
		if (rate !== previous) {
			requested = rate;
			if (rate === null) post("motion:stop", {});
			else post("motion:start", { rateHz: rate });
		}
		if (listeners.size === 0) setStatus("idle");
		else if (!allowed) setStatus("denied");
		else if (previous === null) setStatus("starting");
	}

	const unwatch = $capabilities.listen(sync);

	return {
		motion: {
			$state,
			listen(
				listener: WidgetMotionListener,
				options: WidgetMotionOptions = {},
			) {
				if (disposed) return () => {};
				const key = Symbol("motion");
				listeners.set(key, {
					listener,
					rateHz: clampMotionRate(options.rateHz),
				});
				sync();
				return () => {
					if (listeners.delete(key)) sync();
				};
			},
		} satisfies WidgetMotion,
		handle(envelope: FlwEnvelope) {
			if (requested === null) return;
			if (envelope.type === "motion:state") {
				const status = (envelope.payload as WidgetMotionState | null)?.status;
				if (WIDGET_MOTION_STATUSES.includes(status as WidgetMotionStatus))
					setStatus(status as WidgetMotionStatus);
				return;
			}
			if (envelope.type !== "motion:sample") return;
			const sample = envelope.payload;
			if (!isWidgetMotionSample(sample)) return;
			for (const { listener } of [...listeners.values()]) {
				try {
					listener(sample);
				} catch (error) {
					console.error("[flow-like/widget-sdk] motion listener failed", error);
				}
			}
		},
		/** A new host connection: the next capabilities decide whether to start again. */
		reset() {
			requested = null;
			setStatus(listeners.size > 0 ? "starting" : "idle");
		},
		dispose() {
			if (disposed) return;
			if (requested !== null) post("motion:stop", {});
			disposed = true;
			requested = null;
			unwatch();
			listeners.clear();
			setStatus("idle");
		},
	};
}
