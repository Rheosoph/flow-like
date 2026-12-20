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

export type WidgetCameraFacing = "user" | "environment";

export interface WidgetPhotoOptions {
	/** Which camera opens first; the viewer can switch. Default `environment`. */
	facing?: WidgetCameraFacing;
	/** Longest edge of the photo in pixels, 160 to 4096. Default 1600. */
	maxSize?: number;
	/** JPEG quality, 0.5 to 0.95. Default 0.85. */
	quality?: number;
	signal?: AbortSignal;
}

export interface WidgetPhoto {
	bytes: ArrayBuffer;
	mimeType: string;
	width: number;
	height: number;
}

export interface CameraRequestPayload {
	requestId: string;
	facing: WidgetCameraFacing;
	maxSize: number;
	quality: number;
}

export interface CameraResultPayload {
	requestId: string;
	ok: boolean;
	bytes?: ArrayBuffer;
	mimeType?: string;
	width?: number;
	height?: number;
	error?: WidgetRequestFailure;
}

export interface WidgetCamera {
	/**
	 * Opens the host's camera view; resolves when the viewer takes a photo and
	 * rejects with `cancelled` when they close it. Needs the `camera`
	 * capability and a call right after a tap in the widget (`needs-tap`).
	 */
	capturePhoto(options?: WidgetPhotoOptions): Promise<WidgetPhoto>;
}

export const MAX_WIDGET_PHOTO_BYTES = 16 * 1024 * 1024;

function within(
	value: number | undefined,
	fallback: number,
	min: number,
	max: number,
) {
	if (value === undefined) return fallback;
	if (!Number.isFinite(value))
		throw new WidgetRequestError(
			"invalid",
			"Camera options must be finite numbers",
		);
	return Math.max(min, Math.min(max, value));
}

export function createWidgetCameraClient(
	post: <T extends FlwMessageType>(type: T, payload: FlwPayloadMap[T]) => void,
	capabilities: () => InitCapabilities,
) {
	let disposed = false;
	const requests = createPendingRequests<WidgetPhoto>({
		prefix: "camera",
		timeoutMs: 10 * 60_000,
		maxInFlight: 1,
		cancel: (requestId) => post("camera:cancel", { requestId }),
	});
	return {
		camera: {
			capturePhoto(options: WidgetPhotoOptions = {}) {
				if (disposed) return Promise.reject(widgetDisposed());
				const granted = capabilities();
				if (granted.camera !== true || granted.preview === true)
					return Promise.reject(
						new WidgetRequestError(
							"not-granted",
							"The camera is not granted to this widget",
						),
					);
				let payload: Omit<CameraRequestPayload, "requestId">;
				try {
					payload = {
						facing: options.facing === "user" ? "user" : "environment",
						maxSize: Math.round(within(options.maxSize, 1600, 160, 4096)),
						quality: within(options.quality, 0.85, 0.5, 0.95),
					};
				} catch (error) {
					return Promise.reject(error);
				}
				return requests.start(
					(requestId) => post("camera:request", { requestId, ...payload }),
					options.signal,
				);
			},
		} satisfies WidgetCamera,
		handle(envelope: FlwEnvelope) {
			if (envelope.type !== "camera:result") return;
			const result = envelope.payload as CameraResultPayload | null;
			if (typeof result?.requestId !== "string") return;
			if (
				result.ok === true &&
				result.bytes instanceof ArrayBuffer &&
				result.bytes.byteLength <= MAX_WIDGET_PHOTO_BYTES &&
				typeof result.mimeType === "string" &&
				Number.isInteger(result.width) &&
				Number.isInteger(result.height)
			)
				requests.resolve(result.requestId, {
					bytes: result.bytes,
					mimeType: result.mimeType,
					width: result.width as number,
					height: result.height as number,
				});
			else
				requests.reject(
					result.requestId,
					hostFailure(result.error, "No photo was taken"),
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
