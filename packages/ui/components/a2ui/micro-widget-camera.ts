import {
	type CameraRequestPayload,
	type CameraResultPayload,
	type FlwEnvelope,
	MAX_WIDGET_PHOTO_BYTES,
	type WidgetRequestErrorCode,
} from "@flow-like/widget-sdk";

export type MicroWidgetCameraRequest = CameraRequestPayload;

export interface MicroWidgetCapturedPhoto {
	blob: Blob;
	width: number;
	height: number;
}

const CAMERA_MESSAGES: Readonly<
	Partial<Record<WidgetRequestErrorCode, string>>
> = {
	"not-granted": "The camera is not granted to this widget",
	paused: "The widget is not on screen",
	busy: "The camera view is already open",
	"needs-tap": "Open the camera from a tap in the widget",
	invalid: "Camera options are out of range",
	denied: "The viewer did not allow camera access",
	unsupported: "There is no camera on this device",
	unavailable: "The camera could not be started",
	cancelled: "The viewer closed the camera",
	failed: "The photo could not be taken",
};

export function cameraFailure(code: WidgetRequestErrorCode) {
	return { code, message: CAMERA_MESSAGES[code] ?? code };
}

/** Maps a `getUserMedia` failure to a widget code. */
export function cameraErrorCode(error: unknown): WidgetRequestErrorCode {
	const name = error instanceof Error ? error.name : "";
	if (name === "NotAllowedError" || name === "SecurityError") return "denied";
	if (name === "NotFoundError" || name === "OverconstrainedError")
		return "unsupported";
	return "unavailable";
}

/** The photo's size: the frame scaled down so its longest edge fits `maxSize`. */
export function photoSize(
	width: number,
	height: number,
	maxSize: number,
): { width: number; height: number } {
	const scale = Math.min(1, maxSize / Math.max(width, height));
	return {
		width: Math.max(1, Math.round(width * scale)),
		height: Math.max(1, Math.round(height * scale)),
	};
}

function validRequest(payload: CameraRequestPayload): boolean {
	return (
		(payload.facing === "user" || payload.facing === "environment") &&
		Number.isFinite(payload.maxSize) &&
		payload.maxSize >= 160 &&
		payload.maxSize <= 4096 &&
		Number.isFinite(payload.quality) &&
		payload.quality >= 0.5 &&
		payload.quality <= 0.95
	);
}

/**
 * Answers one widget frame's photo requests. The host opens its own camera
 * view; the widget gets only the photo the viewer took. A request needs the
 * `camera` capability, the widget on screen and a tap in the widget, so a
 * widget cannot reopen the view after the viewer closed it.
 */
export function createMicroWidgetCamera(options: {
	enabled: () => boolean;
	/** The viewer just tapped in this widget. */
	activated: () => boolean;
	result: (payload: CameraResultPayload, transfer?: Transferable[]) => void;
	/** The host shows its camera view while a request is open. */
	open: (request: MicroWidgetCameraRequest | null) => void;
}) {
	let disposed = false;
	let visible = false;
	let active: MicroWidgetCameraRequest | null = null;

	const fail = (requestId: string, code: WidgetRequestErrorCode) => {
		if (!disposed)
			options.result({ requestId, ok: false, error: cameraFailure(code) });
	};

	function close(code: WidgetRequestErrorCode | null) {
		const current = active;
		active = null;
		if (!current) return;
		options.open(null);
		if (code) fail(current.requestId, code);
	}

	function request(payload: CameraRequestPayload) {
		const { requestId } = payload;
		if (!options.enabled()) return fail(requestId, "not-granted");
		if (!visible) return fail(requestId, "paused");
		if (active) return fail(requestId, "busy");
		if (!validRequest(payload)) return fail(requestId, "invalid");
		if (!options.activated()) return fail(requestId, "needs-tap");
		active = {
			requestId,
			facing: payload.facing,
			maxSize: Math.round(payload.maxSize),
			quality: payload.quality,
		};
		options.open(active);
	}

	return {
		handle(envelope: FlwEnvelope) {
			if (disposed) return;
			const payload = envelope.payload as { requestId?: unknown } | null;
			if (typeof payload?.requestId !== "string") return;
			if (envelope.type === "camera:request")
				request(payload as CameraRequestPayload);
			else if (
				envelope.type === "camera:cancel" &&
				active?.requestId === payload.requestId
			)
				close(null);
		},
		/** The viewer took a photo in the host's camera view. */
		async capture(requestId: string, photo: MicroWidgetCapturedPhoto) {
			if (disposed || active?.requestId !== requestId) return;
			const current = active;
			if (photo.blob.size > MAX_WIDGET_PHOTO_BYTES) {
				close("failed");
				return;
			}
			let bytes: ArrayBuffer;
			try {
				bytes = await photo.blob.arrayBuffer();
			} catch {
				if (active === current) close("failed");
				return;
			}
			if (disposed || active !== current) return;
			active = null;
			options.open(null);
			options.result(
				{
					requestId,
					ok: true,
					bytes,
					mimeType: photo.blob.type || "image/jpeg",
					width: photo.width,
					height: photo.height,
				},
				[bytes],
			);
		},
		/** The camera view closed without a photo. */
		dismiss(requestId: string, code: WidgetRequestErrorCode = "cancelled") {
			if (active?.requestId === requestId) close(code);
		},
		/** Whether the widget is on screen on a shown page of a visible document. */
		setVisible(next: boolean) {
			visible = next;
			if (!next) close("paused");
		},
		/** The frame loaded a new document. */
		reset() {
			close(null);
		},
		revoke() {
			close("not-granted");
		},
		dispose() {
			close(null);
			disposed = true;
		},
	};
}
