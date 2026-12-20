"use client";

import type { WidgetMediaState } from "@flow-like/widget-sdk";
import { useApiAccountId } from "../../../hooks/use-api-account-id";
import {
	useElementOnScreen,
	watchElementOnScreen,
} from "../../../hooks/use-element-on-screen";
import {
	type MicroWidgetCameraRequest,
	createMicroWidgetCamera,
} from "../micro-widget-camera";
import { MicroWidgetCameraDialog } from "../micro-widget-camera-dialog";
import {
	browserDevicePlatform,
	createMicroWidgetDevice,
	elementInViewport,
	frameActivation,
	microWidgetDeviceSupport,
	pageHasBeenTapped,
} from "../micro-widget-device";
import { createMicroWidgetLocation } from "../micro-widget-location";
import {
	createMicroWidgetMedia,
	publicWidgetProps,
	readPublicMediaGrants,
} from "../micro-widget-media";

import { i18n as i18next, useTranslation } from "@flow-like/locales";
import type {
	EventPayload,
	InitCapabilities,
	QueryResultPayload,
	ResizePayload,
	ThemeState,
	ValueChangedPayload,
} from "@flow-like/widget-sdk";
import { validateSchema } from "@flow-like/widget-sdk";
import { MinimizeIcon, TriangleAlert } from "lucide-react";
import { useTheme } from "next-themes";
import {
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import { usePackageTransferProgress } from "../../../hooks/use-package-transfer-progress";
import { getApiUrl } from "../../../lib/api-url";
import { isTauri } from "../../../lib/platform";
import type {
	PackageTransferPart,
	PackageTransferProgress,
} from "../../../lib/schema/wasm";
import { cn, humanFileSize } from "../../../lib/utils";
import type { WidgetStorageScope } from "../../../lib/widget-storage/store";
import { useBackend, useSignedIn } from "../../../state/backend-state";
import { useInterfaceApproval } from "../../../state/interface-approval";
import { Button } from "../../ui/button";
import { Card, CardContent } from "../../ui/card";
import { Progress } from "../../ui/progress";
import { Skeleton } from "../../ui/skeleton";
import {
	useActionContext,
	useExecuteAction,
	useSetElementValue,
} from "../ActionHandler";
import type { ComponentProps } from "../ComponentRegistry";
import { resolveInlineStyle, resolveStyle } from "../StyleResolver";
import { resolveEventActions } from "../event-handlers";
import {
	MicroWidgetBlockedCard,
	MicroWidgetQueuedCard,
	MicroWidgetReloadAction,
	MicroWidgetUnsupportedCard,
} from "../micro-widget-capability-dialog";
import { MicroWidgetConsentDialog } from "../micro-widget-consent-dialog";
import {
	microWidgetConsentQueueKey,
	useMicroWidgetConsentQueue,
} from "../micro-widget-consent-queue";
import {
	type FlwEnvelope,
	MICRO_WIDGET_DEFAULT_HEIGHT,
	MICRO_WIDGET_EVENT_BURST,
	MICRO_WIDGET_EVENT_RATE_PER_SECOND,
	MICRO_WIDGET_READY_TIMEOUT_MS,
	type QueryCorrelator,
	TokenBucket,
	acceptHostEnvelope,
	clampWidgetHeight,
	createEnvelope,
	createQueryCorrelator,
	diffMicroWidgetProps,
	generateNonce,
	microWidgetValuesKey,
	readThemeTokens,
	registerMicroWidgetBridge,
	shouldUseHttpSchemeBridge,
} from "../micro-widget-host";
import { createMicroWidgetMicrophone } from "../micro-widget-microphone";
import { createMicroWidgetMotion } from "../micro-widget-motion";
import { createMicroWidgetParking } from "../micro-widget-parking";
import {
	createMicroWidgetRealtime,
	widgetRealtimeScope,
} from "../micro-widget-realtime";
import { useMicroWidgetReloader } from "../micro-widget-reload";
import {
	createMicroWidgetResources,
	resolveAppResource,
} from "../micro-widget-resource";
import { MicroWidgetNoticeSlot } from "../micro-widget-runtime-banner";
import {
	microWidgetFrameAllow,
	microWidgetFrameSandbox,
} from "../micro-widget-sandbox-policy";
import { createMicroWidgetStorage } from "../micro-widget-storage";
import {
	type MicroWidgetUpload,
	type WidgetFileResolution,
	type WidgetUploadTarget,
	createMicroWidgetUpload,
	resolveWidgetFileHandles,
	uploadWidgetFile,
} from "../micro-widget-upload";
import { usePageActive } from "../page-active-context";
import type {
	Action,
	ActionBinding,
	MicroWidgetInstanceComponent,
	Style,
} from "../types";
import {
	type MicroWidgetGrantState,
	microWidgetFrameSrc,
	useMicroWidgetFrameAccess,
	useMicroWidgetGrant,
} from "../use-micro-widget-grant";
import { WidgetInstanceProvider } from "./A2UIWidgetInstance";

type Phase = "loading" | "ready" | "error";

export type MicroWidgetEventRoute =
	| { kind: "actions"; actions: Action[] }
	| { kind: "widget_event" };

/**
 * Named handlers override widget bindings, including an explicit empty list.
 * Existing widget bindings keep their historical dispatch path; only when no
 * binding exists may the formerly executable `actions[0]` act as a fallback.
 */
export function resolveMicroWidgetEventRoute(
	component: MicroWidgetInstanceComponent,
	eventName: string,
): MicroWidgetEventRoute {
	const named = resolveEventActions(
		component.eventHandlers,
		eventName,
		undefined,
	);
	if (named.source !== "none") {
		return { kind: "actions", actions: named.actions };
	}

	if (
		component.actionBindings &&
		Object.prototype.hasOwnProperty.call(component.actionBindings, eventName)
	) {
		return { kind: "widget_event" };
	}

	if (component.actions?.[0]) {
		return { kind: "actions", actions: [component.actions[0]] };
	}

	// Preserve the old no-binding path so diagnostics/toasts remain unchanged.
	return { kind: "widget_event" };
}

type MicroWidgetContractEvent = NonNullable<
	NonNullable<MicroWidgetInstanceComponent["contract"]>["events"]
>[string];

export type MicroWidgetContractEventResolution =
	| { kind: "dropped"; reason: "undeclared" }
	| { kind: "dropped"; reason: "invalid_payload"; errors: string[] }
	| { kind: "dropped"; reason: "unknown_file" }
	| {
			kind: "dispatch";
			route: MicroWidgetEventRoute;
			context: Record<string, unknown>;
	  };

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Widgets may only start work through events their contract declares as own
 * keys. A plain property read would accept inherited members such as
 * `constructor` or `toString`, skip payload validation (no schema) and let the
 * event reach a page `*` handler.
 */
export function readDeclaredMicroWidgetEvent(
	contract: MicroWidgetInstanceComponent["contract"],
	eventName: string,
): MicroWidgetContractEvent | null {
	const events = contract?.events;
	if (
		typeof eventName !== "string" ||
		!isRecord(events) ||
		!Object.prototype.hasOwnProperty.call(events, eventName)
	) {
		return null;
	}
	const spec = events[eventName];
	return isRecord(spec) ? spec : null;
}

const resolveWithoutUploads = (payload: unknown): WidgetFileResolution =>
	resolveWidgetFileHandles(payload, new Map());

/**
 * Gate an iframe event on the contract, validate its payload, and resolve the
 * page-authored route it may start. Anything not declared is dropped before
 * named, wildcard, binding or legacy routing is consulted. File handles in a
 * valid payload are swapped for the files this host uploaded; a handle it did
 * not mint for this widget drops the event.
 */
export function resolveMicroWidgetContractEvent(
	component: MicroWidgetInstanceComponent,
	event: EventPayload,
	resolveFiles: (
		payload: unknown,
	) => WidgetFileResolution = resolveWithoutUploads,
): MicroWidgetContractEventResolution {
	const spec = readDeclaredMicroWidgetEvent(component.contract, event.name);
	if (!spec) return { kind: "dropped", reason: "undeclared" };
	const schema = Object.prototype.hasOwnProperty.call(spec, "payloadSchema")
		? (spec.payloadSchema ?? null)
		: null;
	const validation = validateSchema(schema, event.payload);
	if (!validation.valid) {
		return {
			kind: "dropped",
			reason: "invalid_payload",
			errors: validation.errors,
		};
	}
	const files = resolveFiles(event.payload);
	if (!files.ok) return { kind: "dropped", reason: "unknown_file" };
	const payload = files.payload;
	return {
		kind: "dispatch",
		route: resolveMicroWidgetEventRoute(component, event.name),
		context: {
			...(isRecord(payload) ? payload : {}),
			actionId: event.name,
			payload,
		},
	};
}

function droppedEventMessage(
	resolution: Extract<MicroWidgetContractEventResolution, { kind: "dropped" }>,
	eventName: string,
	instanceId: string,
): string {
	const prefix = `[MicroWidget] dropped event "${eventName}" from "${instanceId}"`;
	switch (resolution.reason) {
		case "undeclared":
			return `${prefix}: not declared in the contract`;
		case "invalid_payload":
			return `${prefix} with invalid payload: ${resolution.errors.join("; ")}`;
		case "unknown_file":
			return `${prefix}: it carries a file handle this widget did not upload`;
	}
}

type ExecuteAction = ReturnType<typeof useExecuteAction>["executeAction"];

/**
 * Start the page-authored route of a dispatched contract event. The payload is
 * data: every action it starts runs with the micro widget origin, so the
 * payload cannot change the route, URL, app, event or feedback it targets.
 */
export async function dispatchMicroWidgetContractEvent(
	resolution: Extract<MicroWidgetContractEventResolution, { kind: "dispatch" }>,
	componentId: string,
	executeAction: ExecuteAction,
): Promise<void> {
	const { route, context } = resolution;
	if (route.kind === "actions") {
		for (const action of route.actions) {
			await executeAction(action, componentId, context, {
				origin: "micro_widget",
			});
		}
		return;
	}

	await executeAction(
		{ name: "widget_event", context },
		componentId,
		undefined,
		{ origin: "micro_widget" },
	);
}

function resolveLocale(): string {
	if (i18next.language) return i18next.language;
	if (typeof navigator !== "undefined" && navigator.language) {
		return navigator.language;
	}
	return "en";
}

type Translate = ReturnType<typeof useTranslation>["t"];

function transferPartLabel(part: PackageTransferPart, t: Translate): string {
	switch (part) {
		case "widgetBundle":
			return t("widgetDownloadingBundle", "Downloading the widgets…");
		case "nodeBinary":
			return t("widgetDownloadingNodes", "Downloading the package's nodes…");
		case "precompiledNodes":
			return t(
				"widgetDownloadingPrecompiled",
				"Downloading the package's precompiled nodes…",
			);
	}
}

/** Over the skeleton of a widget whose package files are still downloading. */
function MicroWidgetDownload({
	progress,
}: {
	readonly progress: PackageTransferProgress;
}) {
	const { t } = useTranslation("common");
	const received = humanFileSize(progress.received, true);
	return (
		<output className="absolute inset-0 z-10 flex flex-col items-center justify-center gap-2 p-4 text-center text-sm">
			<span className="font-medium">{transferPartLabel(progress.part, t)}</span>
			{progress.total ? (
				<>
					<Progress
						value={Math.min(100, (progress.received / progress.total) * 100)}
						className="h-1.5 w-full max-w-xs"
					/>
					<span className="text-xs tabular-nums text-muted-foreground">
						{t("widgetDownloadedOf", "{{received}} of {{total}}", {
							received,
							total: humanFileSize(progress.total, true),
						})}
					</span>
				</>
			) : (
				<span className="text-xs tabular-nums text-muted-foreground">
					{received}
				</span>
			)}
		</output>
	);
}

function grantErrorMessage(
	state: Extract<MicroWidgetGrantState, { status: "error" }>,
	t: Translate,
): string {
	if (state.reason === "bundle_unavailable") return state.detail;
	return state.reason === "policy_unstable"
		? t(
				"widgetPolicyChangedRepeatedly",
				"The widget's permissions changed while they were being granted. Reload the page to try again.",
			)
		: t(
				"widgetGrantFailed",
				"The widget's permissions could not be granted: {{detail}}",
				{ detail: state.detail },
			);
}

function mediaStateLabel(media: WidgetMediaState, t: Translate): string {
	switch (media.state) {
		case "error":
			return media.error ?? t("widgetAudioError", "Playback failed");
		case "loading":
			return t("loading", "Loading…");
		case "playing":
			return t("widgetAudioPlaying", "Playing");
		case "paused":
			return t("widgetAudioPaused", "Paused");
		case "idle":
			return "";
	}
}

/** The platform asks for motion access only from a tap on the host page itself. */
function MicroWidgetMotionPrompt({
	onAllow,
	onDecline,
}: {
	readonly onAllow: () => void;
	readonly onDecline: () => void;
}) {
	const { t } = useTranslation("common");
	return (
		<fieldset
			className="absolute inset-x-2 bottom-2 z-50 m-0 flex min-w-0 items-center gap-2 rounded-md border bg-background p-2 text-sm shadow"
			aria-label={t("widgetCapabilityMotion", "Motion and tilt")}
		>
			<span className="min-w-0 flex-1">
				{t(
					"widgetMotionPrompt",
					"This widget wants to know how your device is tilted.",
				)}
			</span>
			<Button size="sm" onClick={onAllow}>
				{t("allow", "Allow")}
			</Button>
			<Button size="sm" variant="ghost" onClick={onDecline}>
				{t("notNow", "Not now")}
			</Button>
		</fieldset>
	);
}

function MicroWidgetErrorCard({
	elementRef,
	widgetId,
	message,
	onReload,
	onReloadAll,
	isReloadingAll,
}: {
	widgetId: string;
	message: string;
	elementRef?: ComponentProps["elementRef"];
	/** Offered by editors when a different build of the widget is installed. */
	onReload?: () => void;
	onReloadAll?: () => void;
	isReloadingAll?: boolean;
}) {
	const { t } = useTranslation("common");
	return (
		<Card ref={elementRef} className="border-destructive/40 bg-destructive/5">
			<CardContent className="flex items-start gap-2 p-4 text-sm">
				<TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-destructive" />
				<div className="flex min-w-0 flex-col gap-1">
					<p className="font-medium text-destructive">
						{t(
							"widgetQuotwidgetidquotFailedToLoad",
							'Widget "{{widgetId}}" failed to load',
							{ widgetId },
						)}
					</p>
					<p className="text-muted-foreground wrap-break-word">{message}</p>
					{onReload && (
						<MicroWidgetReloadAction
							onReload={onReload}
							onReloadAll={onReloadAll}
							isReloadingAll={isReloadingAll}
						/>
					)}
				</div>
			</CardContent>
		</Card>
	);
}

/** Where this viewer's widget uploads go; an upload reads it when it starts. */
function useMicroWidgetUploadTarget() {
	const backend = useBackend();
	const { appId, resolveTemporaryUploadTarget } = useActionContext();
	const signedIn = useSignedIn();
	const target: WidgetUploadTarget = {
		helper: backend.helperState,
		appId,
		signedIn,
		executionTarget: resolveTemporaryUploadTarget,
	};
	const targetRef = useRef(target);
	targetRef.current = target;
	return targetRef;
}

interface MicroWidgetFrameProps {
	elementRef?: ComponentProps["elementRef"];
	component: MicroWidgetInstanceComponent;
	componentId: string;
	style?: Style;
}

function MicroWidgetFrame({
	elementRef,
	component,
	componentId,
	style,
}: MicroWidgetFrameProps) {
	const { t } = useTranslation("common");
	const {
		instanceId,
		packageId,
		widgetId,
		packageVersion,
		bundleHash,
		contract,
		preview,
	} = component;
	const sizing = contract?.sizing;

	const backend = useBackend();
	const { resolvedTheme } = useTheme();
	const setElementValue = useSetElementValue();
	const { executeAction } = useExecuteAction();
	const { appId } = useActionContext();
	const interfaceApproved = useInterfaceApproval(preview ? undefined : appId);
	const resourceStorageRef = useRef({ appId, storage: backend.storageState });
	resourceStorageRef.current = { appId, storage: backend.storageState };
	const uploadTargetRef = useMicroWidgetUploadTarget();
	const apiAccountId = useApiAccountId();
	const storageScopeRef = useRef<WidgetStorageScope | undefined>(undefined);
	storageScopeRef.current = appId
		? { userId: apiAccountId ?? "anonymous", appId, packageId }
		: undefined;

	const desktop = isTauri();
	const transfer = usePackageTransferProgress(packageId);
	// Consent, capabilities and hosts come from the backend's descriptor of the
	// installed bundle or published version; the page contract is only read to
	// pick the fallback for backends that cannot describe widgets.
	const grant = useMicroWidgetGrant({
		packageId,
		packageVersion,
		bundleHash,
		widgetId,
		preview: preview === true,
		appId,
		interfaceApproved,
		contract,
		props: component.props,
		enabled:
			interfaceApproved !== undefined && (!desktop || Boolean(bundleHash)),
	});
	const grantState = grant.state;
	const frame = grantState.status === "ready" ? grantState.frame : null;
	const framePolicy = frame?.policy;
	const prompt = grant.prompt;
	const queue = useMicroWidgetConsentQueue(
		useMemo(
			() => (prompt ? microWidgetConsentQueueKey(prompt, appId) : null),
			[prompt, appId],
		),
	);
	const { jumpToFront } = queue;
	const { review: reviewGrant } = grant;
	const review = useCallback(() => {
		jumpToFront();
		reviewGrant();
	}, [jumpToFront, reviewGrant]);
	const containerRef = useRef<HTMLDivElement | null>(null);
	const [containerElement, setContainerElement] =
		useState<HTMLDivElement | null>(null);
	const reviewButtonRef = useRef<HTMLButtonElement>(null);
	const setContainer = useCallback(
		(element: HTMLDivElement | null) => {
			containerRef.current = element;
			setContainerElement(element);
			elementRef?.(element);
		},
		[elementRef],
	);
	const restoreFocus = useCallback(() => {
		(reviewButtonRef.current ?? containerRef.current)?.focus();
	}, []);

	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
		!desktop,
	);

	const iframeRef = useRef<HTMLIFrameElement>(null);
	const pageActive = usePageActive();
	const [parking] = useState(() =>
		createMicroWidgetParking(pageActive, performance.now()),
	);
	useLayoutEffect(() => {
		parking.setActive(pageActive, performance.now());
	}, [parking, pageActive]);
	const [nonce] = useState(generateNonce);
	const [phase, setPhase] = useState<Phase>("loading");
	const [errorMessage, setErrorMessage] = useState<string>("");
	const [height, setHeight] = useState<number>(
		() => sizing?.defaultHeight ?? MICRO_WIDGET_DEFAULT_HEIGHT,
	);

	const propsRef = useRef<Record<string, unknown>>(component.props ?? {});
	const [recording, setRecording] = useState(false);
	const [mediaState, setMediaState] = useState<WidgetMediaState>({
		state: "idle",
	});
	const mediaRef = useRef<ReturnType<typeof createMicroWidgetMedia> | null>(
		null,
	);
	const mediaGranted = framePolicy?.media === true;
	const mediaGrants = mediaGranted
		? readPublicMediaGrants(component.props?.publicMediaGrants)
		: [];
	const mediaGrantsRef = useRef(mediaGrants);
	mediaGrantsRef.current = mediaGrants;
	const microphoneRef = useRef<ReturnType<
		typeof createMicroWidgetMicrophone
	> | null>(null);
	const motionRef = useRef<ReturnType<typeof createMicroWidgetMotion> | null>(
		null,
	);
	const [motionPrompt, setMotionPrompt] = useState(false);
	const motionGranted = preview !== true && framePolicy?.motion === true;
	const locationRef = useRef<ReturnType<
		typeof createMicroWidgetLocation
	> | null>(null);
	const locationGranted = preview !== true && framePolicy?.location === true;
	const cameraRef = useRef<ReturnType<typeof createMicroWidgetCamera> | null>(
		null,
	);
	const [cameraRequest, setCameraRequest] =
		useState<MicroWidgetCameraRequest | null>(null);
	const cameraGranted = preview !== true && framePolicy?.camera === true;
	const deviceRef = useRef<ReturnType<typeof createMicroWidgetDevice> | null>(
		null,
	);
	const [fullscreenOverlay, setFullscreenOverlay] = useState(false);
	const deviceSupport = useMemo(
		() => microWidgetDeviceSupport(preview === true),
		[preview],
	);
	const pageActiveRef = useRef(pageActive);
	pageActiveRef.current = pageActive;
	const sensorsOnScreen = useElementOnScreen(
		motionGranted || locationGranted || cameraGranted ? containerElement : null,
	);
	const sensorsVisible = pageActive && sensorsOnScreen;
	const sensorsVisibleRef = useRef(sensorsVisible);
	sensorsVisibleRef.current = sensorsVisible;
	const uploadRef = useRef<MicroWidgetUpload | null>(null);
	const resourcesRef = useRef<ReturnType<
		typeof createMicroWidgetResources
	> | null>(null);
	const storageRef = useRef<ReturnType<typeof createMicroWidgetStorage> | null>(
		null,
	);
	const realtimeRef = useRef<ReturnType<
		typeof createMicroWidgetRealtime
	> | null>(null);
	const realtimeScope = widgetRealtimeScope(
		backend,
		frame,
		appId,
		apiAccountId,
		pageActive && preview !== true && phase !== "error",
	);
	const realtime = !!realtimeScope && framePolicy?.realtime === true;
	const realtimePublish = realtime && framePolicy?.realtimePublish === true;
	const realtimePeers =
		!!realtimeScope &&
		framePolicy?.realtimePeers === true &&
		typeof RTCPeerConnection !== "undefined" &&
		typeof RTCPeerConnection.generateCertificate === "function";
	const hostCapabilities: InitCapabilities = {
		preview: preview === true,
		resources: preview !== true,
		media: mediaGranted,
		mediaIds: mediaGrants.map((mediaGrant) => mediaGrant.id),
		microphone: framePolicy?.microphone === true,
		motion: motionGranted,
		location: locationGranted,
		camera: cameraGranted,
		device: deviceSupport,
		uploads: preview !== true && framePolicy?.uploads === true,
		links: framePolicy?.links === true,
		storage:
			preview !== true && framePolicy?.storage === true && appId !== undefined,
		realtime,
		realtimePublish,
		realtimePeers,
	};
	const capabilitiesRef = useRef(hostCapabilities);
	capabilitiesRef.current = hostCapabilities;
	const lastSentPropsRef = useRef<Record<string, unknown>>({});
	const initSentRef = useRef(false);
	const readyRef = useRef(false);
	const correlatorRef = useRef<QueryCorrelator | null>(null);
	const buckets = useMemo(
		() => ({
			event: new TokenBucket(
				MICRO_WIDGET_EVENT_BURST,
				MICRO_WIDGET_EVENT_RATE_PER_SECOND,
			),
			resize: new TokenBucket(),
		}),
		[],
	);

	const frameAccess = useMicroWidgetFrameAccess(
		frame,
		appId,
		!desktop,
		grant.renewGrant,
	);
	const access = frameAccess.state;

	// No document is fetched until the grant flow and the sandbox access settle; the ready timer waits with them.
	const frameSource = useMemo((): { src: string | null; error?: string } => {
		if (!frame || access.status === "loading") return { src: null };
		if (access.status === "error") {
			return {
				src: null,
				error: t(
					"widgetAccessFailed",
					"The widget's package could not be opened: {{detail}}",
					{ detail: access.detail },
				),
			};
		}
		try {
			return {
				src: microWidgetFrameSrc(frame, {
					desktop,
					useHttpBridge: shouldUseHttpSchemeBridge(
						typeof navigator !== "undefined" ? navigator.userAgent : "",
					),
					apiUrl: profile.isLoading
						? null
						: (path) => getApiUrl(profile.data ?? null, path),
					access: access.access,
				}),
			};
		} catch (error) {
			return {
				src: null,
				error: error instanceof Error ? error.message : String(error),
			};
		}
	}, [frame, access, desktop, profile.isLoading, profile.data, t]);
	const src = frameSource.src;
	// A grant URL can outlive a sign-in. Discard realtime data held in the
	// document on identity changes, including while its page is parked.
	const documentKey =
		src && (framePolicy?.realtime || framePolicy?.realtimePeers)
			? JSON.stringify([
					src,
					appId,
					apiAccountId,
					backend.profile?.hub,
					backend.profile?.secure,
				])
			: src;

	// The frame is the host-authored wrapper; it relays envelopes to the widget.
	const post = useCallback(
		(envelope: FlwEnvelope, transfer: Transferable[] = []) => {
			parking.posted(envelope.type, performance.now());
			iframeRef.current?.contentWindow?.postMessage(envelope, "*", transfer);
		},
		[parking],
	);

	const buildThemeState = useCallback((): ThemeState => {
		const mode = resolvedTheme === "dark" ? "dark" : "light";
		if (typeof document === "undefined") return { mode, tokens: {} };
		const styles = getComputedStyle(document.documentElement);
		return {
			mode,
			tokens: readThemeTokens((name) => styles.getPropertyValue(name)),
		};
	}, [resolvedTheme]);

	const sendInit = useCallback(() => {
		resourcesRef.current?.setProps(publicWidgetProps(propsRef.current));
		lastSentPropsRef.current = propsRef.current;
		initSentRef.current = true;
		post(
			createEnvelope(
				"init",
				{
					props: publicWidgetProps(propsRef.current),
					theme: buildThemeState(),
					locale: resolveLocale(),
					instanceId,
					capabilities: capabilitiesRef.current,
				},
				nonce,
				instanceId,
			),
		);
	}, [post, buildThemeState, instanceId, nonce]);

	/**
	 * A host move — the inline page runtime relocating its portal host between a card slot and
	 * its parking slot — disconnects this iframe, and a disconnected iframe has its browsing
	 * context discarded and reloaded. React state survives that, so without resetting here the
	 * skeleton stays hidden over a blank frame, the ready timeout never re-arms, and every
	 * query issued before the move hangs until it times out.
	 */
	const onGrantFrameLoad = grant.onFrameLoad;
	const onGrantFrameHello = grant.onFrameHello;
	// The SDK can subscribe after hello, before the wrapper's first load event.
	// That event repeats init for the same document. A later load replaces it.
	const firstHello = useRef<Window | null>(null);
	const { onFrameLoad: onAccessFrameLoad, onFrameFailed: onAccessFrameFailed } =
		frameAccess;
	const handleFrameLoad = useCallback(() => {
		if (
			!firstHello.current ||
			firstHello.current !== iframeRef.current?.contentWindow
		)
			realtimeRef.current?.reset();
		firstHello.current = null;
		onGrantFrameLoad();
		onAccessFrameLoad();
		if (initSentRef.current) {
			readyRef.current = false;
			setPhase("loading");
			correlatorRef.current?.dispose();
			microphoneRef.current?.revoke();
			motionRef.current?.reset();
			locationRef.current?.reset();
			cameraRef.current?.reset();
			deviceRef.current?.reset();
			uploadRef.current?.revoke("failed");
			mediaRef.current?.stop();
			resourcesRef.current?.reset();
		}
		sendInit();
	}, [sendInit, onGrantFrameLoad, onAccessFrameLoad]);

	const handleContractEvent = useCallback(
		async (payload: EventPayload) => {
			if (preview === true) return;
			if (!parking.admit(performance.now())) {
				if (parking.dropped())
					console.info(
						`[MicroWidget] page parked: events from "${instanceId}" start no actions until it is shown again (dropped "${payload.name}")`,
					);
				return;
			}
			if (!buckets.event.tryTake()) {
				console.warn(
					`[MicroWidget] rate limit hit, dropped event "${payload.name}" from "${instanceId}"`,
				);
				return;
			}
			const resolution = resolveMicroWidgetContractEvent(
				component,
				payload,
				(value) =>
					uploadRef.current?.resolve(value) ?? resolveWithoutUploads(value),
			);
			if (resolution.kind === "dropped") {
				console.warn(droppedEventMessage(resolution, payload.name, instanceId));
				return;
			}
			await dispatchMicroWidgetContractEvent(
				resolution,
				componentId,
				executeAction,
			);
		},
		[
			preview,
			parking,
			buckets,
			instanceId,
			executeAction,
			componentId,
			component,
		],
	);

	const handleEnvelope = useCallback(
		(envelope: FlwEnvelope) => {
			resourcesRef.current?.handle(envelope);
			microphoneRef.current?.handle(envelope);
			motionRef.current?.handle(envelope);
			locationRef.current?.handle(envelope);
			cameraRef.current?.handle(envelope);
			deviceRef.current?.handle(envelope);
			uploadRef.current?.handle(envelope);
			storageRef.current?.handle(envelope);
			realtimeRef.current?.handle(envelope);
			mediaRef.current?.handle(envelope);
			switch (envelope.type) {
				case "hello":
					realtimeRef.current?.reset();
					firstHello.current = iframeRef.current?.contentWindow ?? null;
					onGrantFrameHello();
					sendInit();
					break;
				case "ready":
					readyRef.current = true;
					setPhase((prev) => (prev === "error" ? prev : "ready"));
					break;
				case "resize": {
					if (sizing?.resizable !== true) break;
					if (!buckets.resize.tryTake()) break;
					const { height: requested } = envelope.payload as ResizePayload;
					setHeight(clampWidgetHeight(requested, sizing));
					break;
				}
				case "event":
					void handleContractEvent(envelope.payload as EventPayload);
					break;
				case "value:changed": {
					const { values } = envelope.payload as ValueChangedPayload;
					setElementValue?.(microWidgetValuesKey(instanceId), values);
					break;
				}
				case "query:result":
					correlatorRef.current?.handleResult(
						envelope.payload as QueryResultPayload,
					);
					break;
				default:
					break;
			}
		},
		[
			sendInit,
			onGrantFrameHello,
			sizing,
			buckets,
			handleContractEvent,
			setElementValue,
			instanceId,
		],
	);

	const handleEnvelopeRef = useRef(handleEnvelope);
	handleEnvelopeRef.current = handleEnvelope;

	useEffect(() => {
		const listener = (event: MessageEvent) => {
			const frame = iframeRef.current;
			if (!frame?.contentWindow || event.source !== frame.contentWindow) return;
			const envelope = acceptHostEnvelope(event.data, instanceId, nonce);
			if (!envelope) return;
			handleEnvelopeRef.current(envelope);
		};
		window.addEventListener("message", listener);
		return () => window.removeEventListener("message", listener);
	}, [instanceId, nonce]);

	// Show the skeleton until the new document completes its handshake.
	// biome-ignore lint/correctness/useExhaustiveDependencies: every document starts loading
	useEffect(() => {
		readyRef.current = false;
		setPhase((prev) => (prev === "error" ? prev : "loading"));
	}, [documentKey]);

	// Ready timeout: once the document URL is known, the widget must complete
	// the flw/1 handshake within the window or the surface shows an error card.
	// Keyed on the phase as well as the document so a reloaded sandbox is held to the
	// same deadline as the first load.
	useEffect(() => {
		if (!documentKey || phase !== "loading") return;
		const timer = setTimeout(() => {
			if (readyRef.current) return;
			setErrorMessage(
				t(
					"theWidgetDidNotBecomeReadyWithinVals",
					"The widget did not become ready within {{val}}s.",
					{ val: Math.round(MICRO_WIDGET_READY_TIMEOUT_MS / 1000) },
				),
			);
			setPhase("error");
		}, MICRO_WIDGET_READY_TIMEOUT_MS);
		return () => clearTimeout(timer);
	}, [documentKey, phase, t]);

	useEffect(() => {
		if (phase === "error") onAccessFrameFailed();
	}, [phase, onAccessFrameFailed]);

	// Query bridge registration (imperative host access via microWidgetQuery).
	useEffect(() => {
		let latestQueryId: string | undefined;
		const correlator = createQueryCorrelator((payload) => {
			latestQueryId = payload.queryId;
			resourcesRef.current?.beginQuery(
				payload.queryId,
				payload.name,
				payload.args,
			);
			post(createEnvelope("query", payload, nonce, instanceId));
		});
		correlatorRef.current = correlator;
		const unregister = registerMicroWidgetBridge(instanceId, {
			query: (name, args, timeout) => {
				const result = correlator.request(name, args, timeout);
				const queryId = latestQueryId;
				return result.then(
					(value) => {
						if (queryId)
							resourcesRef.current?.completeQuery(
								queryId,
								!(isRecord(value) && value.applied === false),
							);
						return value;
					},
					(error) => {
						if (queryId) resourcesRef.current?.completeQuery(queryId, false);
						throw error;
					},
				);
			},
		});
		return () => {
			unregister();
			correlator.dispose();
			correlatorRef.current = null;
		};
	}, [instanceId, nonce, post]);

	// Scope changes must close the old connections before the next document can send requests.
	// biome-ignore lint/correctness/useExhaustiveDependencies: compare the scope by value so prop edits keep the session
	useLayoutEffect(() => {
		const bridge = createMicroWidgetRealtime({
			scope: realtimeScope,
			capabilities: { realtime, realtimePublish, realtimePeers },
			open: async (target, emit, signal) => {
				const { openWidgetRealtime } = await import(
					"../../../lib/realtime/app-realtime"
				);
				signal.throwIfAborted();
				return openWidgetRealtime(target, emit, signal);
			},
			result: (payload) =>
				post(createEnvelope("realtime:result", payload, nonce, instanceId)),
			event: (payload) =>
				post(createEnvelope("realtime:event", payload, nonce, instanceId)),
		});
		realtimeRef.current = bridge;
		return () => {
			bridge.dispose();
			realtimeRef.current = null;
		};
	}, [
		instanceId,
		nonce,
		post,
		documentKey,
		realtime,
		realtimePublish,
		realtimePeers,
		realtimeScope?.backend,
		realtimeScope?.appId,
		realtimeScope?.accountId,
		realtimeScope?.packageId,
		realtimeScope?.packageVersion,
		realtimeScope?.widgetId,
		realtimeScope?.bundleHash,
		backend.profile?.hub,
		backend.profile?.secure,
	]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: every document gets its own microphone, motion, location, camera, device, upload, storage and media session
	useEffect(() => {
		const motion = createMicroWidgetMotion({
			enabled: () => capabilitiesRef.current.motion === true,
			state: (status) =>
				post(createEnvelope("motion:state", { status }, nonce, instanceId)),
			sample: (sample) =>
				post(createEnvelope("motion:sample", sample, nonce, instanceId)),
			prompt: setMotionPrompt,
		});
		motion.setVisible(sensorsVisibleRef.current);
		const location = createMicroWidgetLocation({
			enabled: () => capabilitiesRef.current.location === true,
			result: (payload) =>
				post(createEnvelope("location:result", payload, nonce, instanceId)),
			locate: async (request, signal) => {
				const { readLocationForUserContext } = await import(
					"../../../lib/device-bridge"
				);
				return readLocationForUserContext(
					{ ...request },
					{ appId: resourceStorageRef.current.appId ?? "", signal },
				);
			},
		});
		location.setVisible(sensorsVisibleRef.current);
		const camera = createMicroWidgetCamera({
			enabled: () => capabilitiesRef.current.camera === true,
			activated: () => frameActivation(iframeRef.current) === "widget",
			result: (payload, transfer) =>
				post(
					createEnvelope("camera:result", payload, nonce, instanceId),
					transfer,
				),
			open: setCameraRequest,
		});
		camera.setVisible(sensorsVisibleRef.current);
		const device = createMicroWidgetDevice({
			support: () => capabilitiesRef.current.device ?? deviceSupport,
			activation: () => frameActivation(iframeRef.current),
			hasTapped: pageHasBeenTapped,
			onScreen: () => elementInViewport(containerRef.current),
			watchScreen: (onChange) => {
				const element = containerRef.current;
				if (element) return watchElementOnScreen(element, onChange);
				onChange(false);
				return () => {};
			},
			result: (payload) =>
				post(createEnvelope("device:result", payload, nonce, instanceId)),
			state: (state) =>
				post(createEnvelope("device:state", state, nonce, instanceId)),
			overlay: setFullscreenOverlay,
			platform: browserDevicePlatform({
				element: () => containerRef.current,
				appId: () => resourceStorageRef.current.appId,
			}),
		});
		device.setPageActive(pageActiveRef.current);
		const microphone = createMicroWidgetMicrophone({
			enabled: () => capabilitiesRef.current.microphone === true,
			beforeCapture: () => mediaRef.current?.pause(),
			result: (payload, transfer) =>
				post(
					createEnvelope("microphone:result", payload, nonce, instanceId),
					transfer,
				),
			recording: setRecording,
		});
		const media = createMicroWidgetMedia({
			grants: () => mediaGrantsRef.current,
			state: (state) => {
				setMediaState(state);
				post(createEnvelope("media:state", state, nonce, instanceId));
			},
			result: (result) =>
				post(createEnvelope("media:result", result, nonce, instanceId)),
		});
		const upload = createMicroWidgetUpload({
			enabled: () => capabilitiesRef.current.uploads === true,
			upload: (file, signal, onProgress) =>
				uploadWidgetFile(file, uploadTargetRef.current, signal, onProgress),
			progress: (payload) =>
				post(createEnvelope("file:progress", payload, nonce, instanceId)),
			result: (payload) =>
				post(createEnvelope("file:result", payload, nonce, instanceId)),
		});
		const resources = createMicroWidgetResources({
			enabled: () => capabilitiesRef.current.resources === true,
			desktop,
			resolve: (reference) =>
				resolveAppResource(
					reference,
					resourceStorageRef.current.appId,
					resourceStorageRef.current.storage,
				),
			result: (payload, transfer) =>
				post(
					createEnvelope("resource:result", payload, nonce, instanceId),
					transfer,
				),
		});
		const storage = createMicroWidgetStorage({
			enabled: () => capabilitiesRef.current.storage === true,
			scope: () => storageScopeRef.current,
			result: (payload) =>
				post(createEnvelope("storage:result", payload, nonce, instanceId), [
					...new Set(
						payload.values?.filter(
							(value): value is ArrayBuffer => value instanceof ArrayBuffer,
						),
					),
				]),
		});
		resources.setProps(publicWidgetProps(propsRef.current));
		resourcesRef.current = resources;
		mediaRef.current = media;
		microphoneRef.current = microphone;
		motionRef.current = motion;
		locationRef.current = location;
		cameraRef.current = camera;
		deviceRef.current = device;
		uploadRef.current = upload;
		storageRef.current = storage;
		return () => {
			microphone.dispose();
			motion.dispose();
			location.dispose();
			camera.dispose();
			device.dispose();
			media.dispose();
			upload.dispose();
			resources.dispose();
			storage.dispose();
			mediaRef.current = null;
			microphoneRef.current = null;
			motionRef.current = null;
			locationRef.current = null;
			cameraRef.current = null;
			deviceRef.current = null;
			uploadRef.current = null;
			resourcesRef.current = null;
			storageRef.current = null;
		};
	}, [instanceId, nonce, post, documentKey]);

	// The frame keeps running while its page is parked behind another route. What the host
	// plays or records for it is audible and live outside the frame, so that stops.
	useEffect(() => {
		if (pageActive) return;
		mediaRef.current?.pause();
		microphoneRef.current?.stop();
	}, [pageActive]);

	useEffect(() => {
		deviceRef.current?.setPageActive(pageActive);
	}, [pageActive]);

	useEffect(() => {
		motionRef.current?.setVisible(sensorsVisible);
		locationRef.current?.setVisible(sensorsVisible);
		cameraRef.current?.setVisible(sensorsVisible);
	}, [sensorsVisible]);

	useEffect(() => {
		if (!fullscreenOverlay) return;
		const onKey = (event: KeyboardEvent) => {
			if (event.key === "Escape") deviceRef.current?.exitFullscreen();
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, [fullscreenOverlay]);

	const mediaGrantsKey = JSON.stringify(mediaGrants);
	const capabilitiesKey = JSON.stringify(hostCapabilities);
	// biome-ignore lint/correctness/useExhaustiveDependencies: serialized capability changes revoke outstanding work
	useEffect(() => {
		if (!capabilitiesRef.current.microphone) microphoneRef.current?.revoke();
		if (!capabilitiesRef.current.motion) motionRef.current?.revoke();
		if (!capabilitiesRef.current.location) locationRef.current?.revoke();
		if (!capabilitiesRef.current.camera) cameraRef.current?.revoke();
		if (!capabilitiesRef.current.uploads) uploadRef.current?.revoke();
		if (!capabilitiesRef.current.resources) resourcesRef.current?.reset();
		mediaRef.current?.revoke();
		if (initSentRef.current)
			post(
				createEnvelope(
					"capabilities:update",
					capabilitiesRef.current,
					nonce,
					instanceId,
				),
			);
	}, [mediaGrantsKey, capabilitiesKey, instanceId, nonce, post]);

	// Props updates: element updates merge into component.props upstream; diff
	// against the last sent snapshot and forward only changed keys. Keyed on the
	// serialized props because a2ui resolve() re-parses literalJson to fresh
	// objects every render.
	const propsKey = useMemo(
		() => JSON.stringify(component.props ?? {}),
		[component.props],
	);
	// biome-ignore lint/correctness/useExhaustiveDependencies: keyed on serialized props content, not object identity
	useEffect(() => {
		const nextProps = component.props ?? {};
		propsRef.current = nextProps;
		resourcesRef.current?.setProps(publicWidgetProps(nextProps));
		if (!initSentRef.current) return;
		const patch = diffMicroWidgetProps(
			publicWidgetProps(lastSentPropsRef.current),
			publicWidgetProps(nextProps),
		);
		if (!patch) return;
		lastSentPropsRef.current = nextProps;
		post(createEnvelope("props:update", { props: patch }, nonce, instanceId));
	}, [propsKey]);

	// Theme propagation on resolvedTheme change (buildThemeState identity).
	useEffect(() => {
		if (!initSentRef.current) return;
		post(createEnvelope("theme:change", buildThemeState(), nonce, instanceId));
	}, [buildThemeState, post, nonce, instanceId]);

	const onIframeError = useCallback(() => {
		setErrorMessage(
			t("widgetDocumentFailedToLoad", "The widget document failed to load."),
		);
		setPhase("error");
	}, [t]);

	// A rebuilt local package prunes the placed bundle, so a failure is the cue to look for the new one.
	const reloader = useMicroWidgetReloader();
	const refreshInstalled = reloader?.refresh;
	const failed =
		(desktop && !bundleHash) ||
		grantState.status === "error" ||
		grantState.status === "unsupported" ||
		frameSource.error !== undefined ||
		phase === "error";
	useEffect(() => {
		if (failed) refreshInstalled?.();
	}, [failed, refreshInstalled]);
	const onReload =
		reloader?.updateFor(component) != null
			? () => void reloader.reload(componentId)
			: undefined;

	if (desktop && !bundleHash) {
		return (
			<MicroWidgetErrorCard
				elementRef={elementRef}
				widgetId={widgetId}
				message={t(
					"widgetBundleHashMissing",
					"The widget bundle hash is missing, so the local bundle cannot be resolved.",
				)}
				onReload={onReload}
				onReloadAll={reloader?.reloadAll}
				isReloadingAll={reloader?.isReloadingAll}
			/>
		);
	}

	if (grantState.status === "unsupported") {
		return (
			<MicroWidgetUnsupportedCard
				elementRef={elementRef}
				widgetId={widgetId}
				detail={grantState.detail}
				onReload={onReload}
				onReloadAll={reloader?.reloadAll}
				isReloadingAll={reloader?.isReloadingAll}
			/>
		);
	}

	if (grantState.status === "blocked") {
		return (
			<MicroWidgetBlockedCard
				elementRef={elementRef}
				reviewRef={reviewButtonRef}
				widgetId={widgetId}
				policy={grantState.subject.policy}
				onReview={review}
			/>
		);
	}

	const failure =
		grantState.status === "error"
			? grantErrorMessage(grantState, t)
			: (frameSource.error ?? (phase === "error" ? errorMessage : null));
	if (failure !== null) {
		return (
			<MicroWidgetErrorCard
				elementRef={elementRef}
				widgetId={widgetId}
				message={failure}
				onReload={onReload}
				onReloadAll={reloader?.reloadAll}
				isReloadingAll={reloader?.isReloadingAll}
			/>
		);
	}

	if (grantState.status === "pending" && queue.waiting) {
		return (
			<MicroWidgetQueuedCard
				elementRef={elementRef}
				widgetId={widgetId}
				height={height}
			/>
		);
	}

	return (
		<div
			ref={setContainer}
			tabIndex={-1}
			className={cn(
				"relative w-full overflow-hidden outline-none",
				resolveStyle(style),
				fullscreenOverlay &&
					"fixed inset-0 z-[100] m-0 h-auto w-auto max-w-none rounded-none bg-background pt-[var(--fl-safe-top,0px)] pb-[var(--fl-safe-bottom,0px)]",
			)}
			style={
				fullscreenOverlay ? undefined : { ...resolveInlineStyle(style), height }
			}
			data-widget-fullscreen={fullscreenOverlay ? "overlay" : undefined}
			data-widget-instance={instanceId}
			data-widget-id={widgetId}
			data-widget-consent={grant.consent}
			data-widget-grant={grantState.status}
		>
			{prompt && queue.active && (
				<MicroWidgetConsentDialog
					prompt={prompt}
					actions={grant}
					position={queue.position}
					total={queue.total}
					onRestoreFocus={restoreFocus}
				/>
			)}
			{frame && (
				<MicroWidgetNoticeSlot
					grant={grant}
					onReview={review}
					reviewRef={reviewButtonRef}
				/>
			)}
			{mediaState.state !== "idle" && (
				<fieldset
					className="absolute bottom-2 right-2 z-50 m-0 flex min-w-0 items-center gap-2 rounded border-0 bg-background p-2 text-sm shadow"
					aria-label={t("widgetAudioPlayback", "Widget audio playback")}
				>
					<span>{mediaStateLabel(mediaState, t)}</span>
					<button type="button" onClick={() => void mediaRef.current?.resume()}>
						{t("widgetAudioPlay", "Play")}
					</button>
					<button type="button" onClick={() => mediaRef.current?.pause()}>
						{t("pause", "Pause")}
					</button>
					<button type="button" onClick={() => mediaRef.current?.stop()}>
						{t("widgetAudioStop", "Stop audio")}
					</button>
				</fieldset>
			)}
			{recording && (
				<button
					type="button"
					className="absolute top-2 right-2 z-50 rounded bg-destructive px-3 py-2 text-sm text-destructive-foreground"
					onClick={() => microphoneRef.current?.stop()}
				>
					{t("stopWidgetRecording", "Stop recording")}
				</button>
			)}
			{motionPrompt && (
				<MicroWidgetMotionPrompt
					onAllow={() => motionRef.current?.authorize()}
					onDecline={() => motionRef.current?.decline()}
				/>
			)}
			{fullscreenOverlay && (
				<Button
					size="icon"
					variant="secondary"
					className="absolute top-[calc(var(--fl-safe-top,0px)+0.5rem)] right-2 z-50 shadow"
					aria-label={t("exitFullscreen", "Exit fullscreen")}
					title={t("exitFullscreen", "Exit fullscreen")}
					onClick={() => deviceRef.current?.exitFullscreen()}
				>
					<MinimizeIcon />
				</Button>
			)}
			{cameraRequest && (
				<MicroWidgetCameraDialog
					key={cameraRequest.requestId}
					request={cameraRequest}
					widgetName={widgetId}
					onCapture={(photo) =>
						void cameraRef.current?.capture(cameraRequest.requestId, photo)
					}
					onClose={(code) =>
						cameraRef.current?.dismiss(cameraRequest.requestId, code)
					}
				/>
			)}
			{phase !== "ready" && <Skeleton className="absolute inset-0" />}
			{phase !== "ready" && transfer && (
				<MicroWidgetDownload progress={transfer} />
			)}
			{src ? (
				<iframe
					key={documentKey}
					ref={iframeRef}
					src={src}
					title={t("widgetWidgetid", "Widget {{widgetId}}", { widgetId })}
					sandbox={microWidgetFrameSandbox(framePolicy)}
					allow={microWidgetFrameAllow(framePolicy)}
					referrerPolicy="no-referrer"
					onLoad={handleFrameLoad}
					onError={onIframeError}
					className={cn(
						"h-full w-full border-0",
						phase !== "ready" && "opacity-0",
					)}
				/>
			) : null}
		</div>
	);
}

/**
 * Renders a package-shipped micro widget in a sandboxed opaque-origin iframe
 * (`sandbox="allow-scripts allow-forms"`, never `allow-same-origin`) and speaks
 * the flw/1 host protocol: init/props:update/theme:change/query out, hello/ready/event/
 * query:result/resize/value:changed in. Contract events prefer named handlers,
 * then retain the legacy `widget_event`/component-action fallbacks. Values
 * mirror into the elements payload as `"{instanceId}/values"`. Network sites
 * and browser capabilities come from the backend's descriptor of the widget,
 * never from page JSON. They take effect only through a grant minted after the
 * user approves them; until then no document is loaded. A widget whose
 * permissions were declined runs at baseline and offers Allow in place.
 */
export function A2UIMicroWidget({
	elementRef,
	component,
	componentId,
	style,
}: ComponentProps) {
	const microComponent = component as unknown as MicroWidgetInstanceComponent;
	return (
		<WidgetInstanceProvider
			instanceId={microComponent.instanceId}
			widgetId={microComponent.widgetId}
			componentId={componentId}
			actionBindings={
				(microComponent.actionBindings ?? {}) as Record<string, ActionBinding>
			}
		>
			<MicroWidgetFrame
				// A synced revision needs a new handshake and must recover from the old frame's error.
				key={JSON.stringify([
					microComponent.instanceId,
					microComponent.packageId,
					microComponent.widgetId,
					microComponent.packageVersion,
					microComponent.bundleHash,
				])}
				elementRef={elementRef}
				component={microComponent}
				componentId={componentId}
				style={style ?? microComponent.style}
			/>
		</WidgetInstanceProvider>
	);
}
