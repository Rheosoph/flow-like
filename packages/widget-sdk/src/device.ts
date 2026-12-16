import { type ReadableAtom, atom } from "nanostores";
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

export type WidgetHaptic =
	| "selection"
	| "light"
	| "medium"
	| "heavy"
	| "success"
	| "warning"
	| "error";

export const WIDGET_HAPTICS: readonly WidgetHaptic[] = [
	"selection",
	"light",
	"medium",
	"heavy",
	"success",
	"warning",
	"error",
];

export interface WidgetShareData {
	title?: string;
	text?: string;
	/** An http or https address. */
	url?: string;
}

/** What this host can do for `bridge.device`; false means the call rejects with `unsupported`. */
export interface WidgetDeviceSupport {
	clipboard: boolean;
	share: boolean;
	fullscreen: boolean;
	wakeLock: boolean;
	haptics: boolean;
}

export interface WidgetDeviceState {
	/** The widget fills the screen (or the app window where the platform has no full screen). */
	fullscreen: boolean;
	/** The screen is kept on for this widget. */
	awake: boolean;
}

export type DeviceRequestPayload =
	| { requestId: string; action: "copyText"; text: string }
	| { requestId: string; action: "share"; data: WidgetShareData }
	| { requestId: string; action: "fullscreen"; on: boolean }
	| { requestId: string; action: "wakeLock"; on: boolean }
	| { requestId: string; action: "haptic"; kind: WidgetHaptic };

type WithoutId<T> = T extends unknown ? Omit<T, "requestId"> : never;
export type DeviceAction = WithoutId<DeviceRequestPayload>;

export interface DeviceResultPayload {
	requestId: string;
	ok: boolean;
	error?: WidgetRequestFailure;
}

/**
 * Things any web page may do after a tap. They need no capability: the host
 * runs them only right after the viewer tapped and while the widget is on
 * screen. `copyText` and `share` also need that tap to land in this widget.
 */
export interface WidgetDevice {
	readonly $state: ReadableAtom<WidgetDeviceState>;
	copyText(text: string): Promise<void>;
	share(data: WidgetShareData): Promise<void>;
	setFullscreen(on: boolean): Promise<void>;
	/** Keeps the screen on while the widget is on screen; asking needs a tap, letting go does not. */
	keepAwake(on: boolean): Promise<void>;
	/** A short vibration after the viewer has tapped the page at least once; silently ignored where unsupported. */
	haptic(kind?: WidgetHaptic): void;
}

export const MAX_WIDGET_COPY_BYTES = 1024 * 1024;
export const MAX_WIDGET_SHARE_CHARS = 4096;

const unsupported = (feature: string) =>
	Promise.reject(
		new WidgetRequestError("unsupported", `${feature} is unavailable here`),
	);

function validShareData(data: WidgetShareData): boolean {
	const fields = [data.title, data.text, data.url];
	if (fields.every((field) => field === undefined || field === ""))
		return false;
	if (
		fields.some(
			(field) =>
				field !== undefined &&
				(typeof field !== "string" || field.length > MAX_WIDGET_SHARE_CHARS),
		)
	)
		return false;
	if (data.url === undefined || data.url === "") return true;
	try {
		const { protocol } = new URL(data.url);
		return protocol === "https:" || protocol === "http:";
	} catch {
		return false;
	}
}

export function createWidgetDeviceClient(
	post: <T extends FlwMessageType>(type: T, payload: FlwPayloadMap[T]) => void,
	capabilities: () => InitCapabilities,
) {
	let disposed = false;
	let haptics = 0;
	const $state = atom<WidgetDeviceState>({ fullscreen: false, awake: false });
	const requests = createPendingRequests<void>({
		prefix: "device",
		timeoutMs: 120_000,
		maxInFlight: 8,
		cancel: () => {},
	});
	const support = (): Partial<WidgetDeviceSupport> =>
		capabilities().device ?? {};
	const send = (request: Exclude<DeviceAction, { action: "haptic" }>) => {
		if (disposed) return Promise.reject(widgetDisposed());
		return requests.start((requestId) =>
			post("device:request", { requestId, ...request } as DeviceRequestPayload),
		);
	};

	return {
		device: {
			$state,
			copyText(text: string) {
				if (!support().clipboard) return unsupported("The clipboard");
				if (
					typeof text !== "string" ||
					new TextEncoder().encode(text).byteLength > MAX_WIDGET_COPY_BYTES
				)
					return Promise.reject(
						new WidgetRequestError("invalid", "Copy text up to 1 MiB"),
					);
				return send({ action: "copyText", text });
			},
			share(data: WidgetShareData) {
				if (!support().share) return unsupported("Sharing");
				if (!data || typeof data !== "object" || !validShareData(data))
					return Promise.reject(
						new WidgetRequestError(
							"invalid",
							"Share a title, text or http(s) address of up to 4096 characters",
						),
					);
				const { title, text, url } = data;
				return send({ action: "share", data: { title, text, url } });
			},
			setFullscreen(on: boolean) {
				if (!support().fullscreen) return unsupported("Full screen");
				return send({ action: "fullscreen", on: on === true });
			},
			keepAwake(on: boolean) {
				if (!support().wakeLock) return unsupported("Keeping the screen on");
				return send({ action: "wakeLock", on: on === true });
			},
			haptic(kind: WidgetHaptic = "light") {
				if (disposed || !support().haptics || !WIDGET_HAPTICS.includes(kind))
					return;
				post("device:request", {
					requestId: `haptic-${++haptics}`,
					action: "haptic",
					kind,
				});
			},
		} satisfies WidgetDevice,
		handle(envelope: FlwEnvelope) {
			if (envelope.type === "device:state") {
				const state = envelope.payload as Partial<WidgetDeviceState> | null;
				if (
					typeof state?.fullscreen === "boolean" &&
					typeof state.awake === "boolean"
				)
					$state.set({ fullscreen: state.fullscreen, awake: state.awake });
				return;
			}
			if (envelope.type !== "device:result") return;
			const result = envelope.payload as DeviceResultPayload | null;
			if (typeof result?.requestId !== "string") return;
			if (result.ok === true) requests.resolve(result.requestId, undefined);
			else
				requests.reject(
					result.requestId,
					hostFailure(result.error, "The host could not do this"),
				);
		},
		reset() {
			requests.rejectAll(connectionReplaced);
			$state.set({ fullscreen: false, awake: false });
		},
		dispose() {
			disposed = true;
			requests.rejectAll(widgetDisposed);
		},
	};
}
