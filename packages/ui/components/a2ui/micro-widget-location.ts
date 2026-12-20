import {
	type FlwEnvelope,
	type LocationRequestPayload,
	type LocationResultPayload,
	type WidgetPosition,
	type WidgetRequestErrorCode,
	isWidgetPosition,
} from "@flow-like/widget-sdk";

export interface MicroWidgetLocationOptions {
	highAccuracy: boolean;
	maximumAgeMs: number;
	timeoutMs: number;
}

export type MicroWidgetLocate = (
	options: MicroWidgetLocationOptions,
	signal: AbortSignal,
) => Promise<WidgetPosition>;

const LOCATION_ERROR_CODES: Readonly<Record<string, WidgetRequestErrorCode>> = {
	permission_denied: "denied",
	permission_required: "denied",
	timeout: "timeout",
	foreground_required: "paused",
	unsupported: "unsupported",
	cancelled: "cancelled",
	invalid_arguments: "invalid",
};

const LOCATION_MESSAGES: Readonly<
	Partial<Record<WidgetRequestErrorCode, string>>
> = {
	"not-granted": "Location is not granted to this widget",
	paused: "The widget is not on screen",
	busy: "A location request is already running",
	invalid:
		"Location needs a maximum age from 0 to 300000 ms and a timeout from 100 to 120000 ms",
	denied: "The viewer did not allow location access",
	timeout: "No position arrived before the timeout",
	unsupported: "Location is unavailable on this device",
	cancelled: "The location request was cancelled",
	unavailable: "The device could not determine its position",
};

export function locationErrorCode(error: unknown): WidgetRequestErrorCode {
	const code =
		error && typeof error === "object" && "code" in error
			? (error as { code: unknown }).code
			: undefined;
	return typeof code === "string"
		? (LOCATION_ERROR_CODES[code] ?? "unavailable")
		: "unavailable";
}

function validOptions(payload: LocationRequestPayload): boolean {
	return (
		typeof payload.highAccuracy === "boolean" &&
		Number.isInteger(payload.maximumAgeMs) &&
		payload.maximumAgeMs >= 0 &&
		payload.maximumAgeMs <= 300_000 &&
		Number.isInteger(payload.timeoutMs) &&
		payload.timeoutMs >= 100 &&
		payload.timeoutMs <= 120_000
	);
}

function position(fix: WidgetPosition): WidgetPosition {
	return {
		latitude: fix.latitude,
		longitude: fix.longitude,
		accuracy: fix.accuracy,
		altitude: fix.altitude ?? null,
		altitudeAccuracy: fix.altitudeAccuracy ?? null,
		speed: fix.speed ?? null,
		heading: fix.heading ?? null,
		timestamp: fix.timestamp,
	};
}

/**
 * Answers one widget frame's position requests with the host's location
 * reader. The `location` capability is the viewer's consent for this widget;
 * the system still asks once for the app itself. One request runs at a time,
 * only while the widget is on screen.
 */
export function createMicroWidgetLocation(options: {
	enabled: () => boolean;
	result: (payload: LocationResultPayload) => void;
	locate: MicroWidgetLocate;
}) {
	let disposed = false;
	let visible = false;
	let active: { requestId: string; controller: AbortController } | null = null;

	const fail = (requestId: string, code: WidgetRequestErrorCode) => {
		if (disposed) return;
		options.result({
			requestId,
			ok: false,
			error: { code, message: LOCATION_MESSAGES[code] ?? code },
		});
	};

	function abort(code: WidgetRequestErrorCode | null) {
		const current = active;
		active = null;
		if (!current) return;
		current.controller.abort();
		if (code) fail(current.requestId, code);
	}

	async function request(payload: LocationRequestPayload) {
		const { requestId } = payload;
		if (!options.enabled()) return fail(requestId, "not-granted");
		if (!visible) return fail(requestId, "paused");
		if (active) return fail(requestId, "busy");
		if (!validOptions(payload)) return fail(requestId, "invalid");
		const current = { requestId, controller: new AbortController() };
		active = current;
		try {
			const fix = position(
				await options.locate(
					{
						highAccuracy: payload.highAccuracy,
						maximumAgeMs: payload.maximumAgeMs,
						timeoutMs: payload.timeoutMs,
					},
					current.controller.signal,
				),
			);
			if (active !== current || disposed) return;
			active = null;
			if (!isWidgetPosition(fix)) fail(requestId, "unavailable");
			else options.result({ requestId, ok: true, position: fix });
		} catch (error) {
			if (active !== current) return;
			active = null;
			fail(requestId, locationErrorCode(error));
		}
	}

	return {
		handle(envelope: FlwEnvelope) {
			if (disposed) return;
			const payload = envelope.payload as { requestId?: unknown } | null;
			if (typeof payload?.requestId !== "string") return;
			if (envelope.type === "location:request")
				void request(payload as LocationRequestPayload);
			else if (
				envelope.type === "location:cancel" &&
				active?.requestId === payload.requestId
			)
				abort(null);
		},
		/** Whether the widget is on screen on a shown page of a visible document. */
		setVisible(next: boolean) {
			visible = next;
			if (!next) abort("paused");
		},
		/** The frame loaded a new document. */
		reset() {
			abort(null);
		},
		revoke() {
			abort("not-granted");
		},
		dispose() {
			abort(null);
			disposed = true;
		},
	};
}
