import type {
	FlwEnvelope,
	FlwMessageType,
	FlwPayloadMap,
	InitCapabilities,
} from "./protocol";
import {
	WidgetRequestError,
	type WidgetRequestFailure,
	connectionReplaced,
	createPendingRequests,
	hostFailure,
	widgetDisposed,
} from "./request";

/** One position fix in WGS 84; optional readings are null when the device does not report them. */
export interface WidgetPosition {
	latitude: number;
	longitude: number;
	/** Radius of the 95% confidence circle in metres. */
	accuracy: number;
	altitude: number | null;
	altitudeAccuracy: number | null;
	/** Metres per second. */
	speed: number | null;
	/** Degrees clockwise from true north, 0 to 360. */
	heading: number | null;
	/** When the fix was taken, in epoch milliseconds. */
	timestamp: number;
}

export interface WidgetLocationOptions {
	/** Ask for GPS-level accuracy; slower and uses more battery. Default false. */
	highAccuracy?: boolean;
	/** Accept a cached fix this old, 0 to 300000 ms. Default 0. */
	maximumAgeMs?: number;
	/** Give up after this long once the viewer allowed it, 100 to 120000 ms. Default 10000. */
	timeoutMs?: number;
	signal?: AbortSignal;
}

export interface LocationRequestPayload {
	requestId: string;
	highAccuracy: boolean;
	maximumAgeMs: number;
	timeoutMs: number;
}

export interface LocationResultPayload {
	requestId: string;
	ok: boolean;
	position?: WidgetPosition;
	error?: WidgetRequestFailure;
}

export interface WidgetLocation {
	/** The viewer's current position; needs the `location` capability and the widget on screen. */
	current(options?: WidgetLocationOptions): Promise<WidgetPosition>;
}

/** Room for the system's own permission prompt on top of the fix timeout. */
const PROMPT_ALLOWANCE_MS = 120_000;

const finite = (value: unknown): value is number =>
	typeof value === "number" && Number.isFinite(value);
const optional = (value: unknown): value is number | null =>
	value === null || finite(value);

export function isWidgetPosition(value: unknown): value is WidgetPosition {
	if (typeof value !== "object" || value === null) return false;
	const position = value as Record<string, unknown>;
	return (
		finite(position.latitude) &&
		Math.abs(position.latitude) <= 90 &&
		finite(position.longitude) &&
		Math.abs(position.longitude) <= 180 &&
		finite(position.accuracy) &&
		position.accuracy >= 0 &&
		optional(position.altitude) &&
		optional(position.altitudeAccuracy) &&
		optional(position.speed) &&
		optional(position.heading) &&
		finite(position.timestamp)
	);
}

function wholeIn(
	value: number | undefined,
	fallback: number,
	min: number,
	max: number,
) {
	if (value === undefined) return fallback;
	if (!Number.isFinite(value))
		throw new WidgetRequestError(
			"invalid",
			"Location options must be finite numbers",
		);
	return Math.round(Math.max(min, Math.min(max, value)));
}

export function createWidgetLocationClient(
	post: <T extends FlwMessageType>(type: T, payload: FlwPayloadMap[T]) => void,
	capabilities: () => InitCapabilities,
) {
	let disposed = false;
	const requests = createPendingRequests<WidgetPosition>({
		prefix: "location",
		timeoutMs: 120_000 + PROMPT_ALLOWANCE_MS,
		maxInFlight: 1,
		cancel: (requestId) => post("location:cancel", { requestId }),
	});
	return {
		location: {
			current(options: WidgetLocationOptions = {}) {
				if (disposed) return Promise.reject(widgetDisposed());
				const granted = capabilities();
				if (granted.location !== true || granted.preview === true)
					return Promise.reject(
						new WidgetRequestError(
							"not-granted",
							"Location is not granted to this widget",
						),
					);
				let payload: Omit<LocationRequestPayload, "requestId">;
				try {
					payload = {
						highAccuracy: options.highAccuracy === true,
						maximumAgeMs: wholeIn(options.maximumAgeMs, 0, 0, 300_000),
						timeoutMs: wholeIn(options.timeoutMs, 10_000, 100, 120_000),
					};
				} catch (error) {
					return Promise.reject(error);
				}
				return requests.start(
					(requestId) => post("location:request", { requestId, ...payload }),
					options.signal,
				);
			},
		} satisfies WidgetLocation,
		handle(envelope: FlwEnvelope) {
			if (envelope.type !== "location:result") return;
			const result = envelope.payload as LocationResultPayload | null;
			if (typeof result?.requestId !== "string") return;
			if (result.ok === true && isWidgetPosition(result.position))
				requests.resolve(result.requestId, result.position);
			else
				requests.reject(
					result.requestId,
					hostFailure(result.error, "The location could not be read"),
				);
		},
		reset() {
			requests.rejectAll(connectionReplaced);
		},
		dispose() {
			disposed = true;
			requests.rejectAll(widgetDisposed, true);
		},
	};
}
