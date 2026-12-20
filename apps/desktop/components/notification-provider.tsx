"use client";

import { useClientRouter } from "@flow-like/flow-like-ui/lib/client-navigation";

import { useBackend, useHub } from "@flow-like/flow-like-ui";
import type {
	IIntercomEvent,
	INotificationEvent,
} from "@flow-like/flow-like-ui";
import { legacyChatRoute } from "@flow-like/flow-like-ui/components/bots-tab/dock-selection";
import { NotificationIcon } from "@flow-like/flow-like-ui/components/notifications/notification-icon";
import { useUserAvailability } from "@flow-like/flow-like-ui/hooks/use-user-availability";
import { getApiOrigin } from "@flow-like/flow-like-ui/lib/api-url";
import {
	shouldPresentUserNotification,
	waitForAvailabilityToSettle,
} from "@flow-like/flow-like-ui/lib/availability-notifications";
import { isScriptNavigationUrl } from "@flow-like/flow-like-ui/lib/navigation-url";
import { remoteNotificationIcon } from "@flow-like/flow-like-ui/lib/notification-icon";
import { useQueryClient } from "@tanstack/react-query";
import { invoke } from "@tauri-apps/api/core";
import { type Event, type UnlistenFn, listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { useAuth } from "react-oidc-context";
import { toast } from "sonner";
import { fetcher } from "../lib/api";
import {
	FLOW_NOTIFICATION_EVENT,
	type FlowNotificationBatchDetail,
} from "../lib/flow-notification-events";
import {
	type NativeBotActivityToken,
	createBotActivityRegistrar,
} from "../lib/native-bot-activities";
import {
	type NativeBotPushIdentity,
	matchesBotPushIdentity,
} from "../lib/native-bot-notifications";
import {
	type LocalNotificationOptions,
	presentLocalNotification,
	remoteNotificationPriority,
	shouldShowRemotePushToast,
} from "../lib/notification-presentation";
import { addLocalNotification } from "../lib/notifications-db";
import {
	REMOTE_PUSH_PREFERENCE_EVENT,
	REMOTE_PUSH_REGISTRATION_EVENT,
	type RemotePushApi,
	type RemotePushListener,
	type RemotePushPayload,
	canUseRemotePushForPlatform,
	detectPushPlatform,
	getPushDeviceId,
	isRemotePushPreferenceEnabled,
	loadRemotePushPlugin,
} from "../lib/remote-push";
import { startRemotePushRegistration } from "../lib/remote-push-registration";
import type { TauriBackend } from "./tauri-provider";

type NotificationPermission = "granted" | "denied" | "default";
type NotificationApi = {
	isPermissionGranted: () => Promise<boolean>;
	requestPermission: () => Promise<NotificationPermission>;
	sendNotification: (options: LocalNotificationOptions) => Promise<void>;
};

type RemotePushPluginState = "loading" | "available" | "unavailable";

const LOCAL_EXECUTION_SUB = "local";

async function loadNotificationPlugin(): Promise<NotificationApi | null> {
	try {
		const mod = await import("@tauri-apps/plugin-notification");
		return {
			isPermissionGranted: mod.isPermissionGranted,
			requestPermission: mod.requestPermission,
			// The public JS wrapper discards the native promise. Await scheduling
			// here so attachment failures can fall back to a text notification.
			sendNotification: (options) =>
				invoke<void>("plugin:notification|notify", { options }),
		};
	} catch {
		return null;
	}
}

/** Bot chat links name `/bots` (what servers still send) or the chat page itself. */
const BOT_CHAT_PATHS: readonly string[] = ["/bots", "/chat"];

function isBotChatFocused(link?: string | null): boolean {
	if (!link || typeof window === "undefined" || !document.hasFocus()) {
		return false;
	}
	const target = new URL(link, window.location.origin);
	const botId = target.searchParams.get("bot");
	if (!BOT_CHAT_PATHS.includes(target.pathname) || !botId) return false;
	const here = new URL(window.location.href);
	return (
		here.pathname.replace(/\/$/, "") === "/chat" &&
		here.searchParams.get("bot") === botId
	);
}

function showNotificationToast(
	title: string,
	description?: string,
	icon?: string,
	appId?: string,
) {
	toast.info(title, {
		description,
		icon: <NotificationIcon icon={icon} appId={appId} className="size-5" />,
	});
}

function dataString(
	data: Record<string, unknown>,
	key: string,
): string | undefined {
	const value = data[key];
	return typeof value === "string" && value.trim().length > 0
		? value
		: undefined;
}

function normalizeColdStartPayload(
	userInfo: Record<string, unknown>,
): RemotePushPayload {
	const data: Record<string, unknown> = {};
	let title: string | undefined;
	let body: string | undefined;
	let badge: number | undefined;
	let sound: string | undefined;
	let category: string | undefined;

	for (const [key, value] of Object.entries(userInfo)) {
		if (key === "aps" && value && typeof value === "object") {
			const aps = value as Record<string, unknown>;
			const alert = aps.alert;
			if (alert && typeof alert === "object") {
				const alertObj = alert as Record<string, unknown>;
				if (typeof alertObj.title === "string") title = alertObj.title;
				if (typeof alertObj.body === "string") body = alertObj.body;
			} else if (typeof alert === "string") {
				body = alert;
			}
			if (typeof aps.badge === "number") badge = aps.badge;
			if (typeof aps.sound === "string") sound = aps.sound;
			if (typeof aps.category === "string") category = aps.category;
			continue;
		}
		if (key === "from" || key === "collapse_key" || key === "message_type") {
			continue;
		}
		if (key.startsWith("gcm.") || key.startsWith("google.")) continue;
		data[key] = value;
	}

	return { title, body, data, badge, sound, category };
}

/**
 * Bot pushes still link `/bots?conversation=` (installed apps only know that form); a tap opens
 * the chat page itself instead of loading the org chart only to be redirected.
 */
function chatPathOf(path: string): string {
	const url = new URL(path, "http://app.invalid");
	if (url.pathname.replace(/\/$/, "") !== "/bots") return path;
	return legacyChatRoute(url.searchParams) ?? path;
}

function appPathFromNotificationLink(link: string): string | null {
	if (link.startsWith("/") && !link.startsWith("//")) {
		return chatPathOf(link);
	}

	try {
		const url = new URL(link);
		const currentHost =
			typeof window !== "undefined" ? window.location.hostname : null;
		const isKnownAppHost =
			url.hostname === "app.flow-like.com" ||
			url.hostname === "localhost" ||
			url.hostname === "127.0.0.1" ||
			url.hostname === currentHost;
		if (
			(url.protocol === "https:" || url.protocol === "http:") &&
			isKnownAppHost
		) {
			return chatPathOf(`${url.pathname}${url.search}${url.hash}`);
		}
	} catch {
		return null;
	}

	return null;
}

/**
 * A Tauri command the running build never registered: the plugin ships in the
 * JS bundle for every platform, but its native half only exists on mobile.
 */
function isMissingPluginCommand(error: unknown): boolean {
	const message = typeof error === "string" ? error : (error as Error)?.message;
	return (
		typeof message === "string" &&
		(message.includes("not allowed") || message.includes("Command not found"))
	);
}

interface NotificationProviderProps {
	appId?: string;
}

export default function NotificationProvider({
	appId,
}: NotificationProviderProps = {}) {
	const auth = useAuth();
	const router = useClientRouter();
	const backend = useBackend();
	const availability = useUserAvailability();
	const localAvailability = useUserAvailability({ local: true });
	const availabilityRef = useRef(availability.data);
	availabilityRef.current = availability.data;
	const localAvailabilityRef = useRef(localAvailability.data);
	localAvailabilityRef.current = localAvailability.data;
	const availabilityLoadingRef = useRef(false);
	availabilityLoadingRef.current =
		availability.isLoading || localAvailability.isLoading;
	const settleAvailability = useCallback(
		() => waitForAvailabilityToSettle(() => availabilityLoadingRef.current),
		[],
	);
	const tauriBackend = backend as TauriBackend | undefined;
	const authContext = tauriBackend?.auth ?? auth;
	const currentUser = authContext.user;
	const isAuthenticated = authContext.isAuthenticated;
	const hub = useHub();
	const queryClient = useQueryClient();
	const userId = currentUser?.profile?.sub ?? "offline-user";
	const pushIdentity = useRef<NativeBotPushIdentity | undefined>(undefined);
	pushIdentity.current =
		isAuthenticated &&
		!authContext.isLoading &&
		backend?.profile?.id &&
		currentUser?.profile?.sub
			? {
					scope: JSON.stringify([
						getApiOrigin(backend.profile),
						backend.profile.id,
						currentUser.profile.sub,
					]),
					subject: currentUser.profile.sub,
				}
			: undefined;
	const notificationApi = useRef<NotificationApi | null>(null);
	const permissionGranted = useRef<boolean>(false);
	// Signed-in runs persist notifications to the hub (the run carries a token),
	// so a local copy would be a duplicate. Tracked in a ref so the long-lived
	// stream listeners always read the current value, not a stale closure.
	const hubOwnsPersistenceRef = useRef<boolean>(false);
	hubOwnsPersistenceRef.current =
		Boolean(isAuthenticated) && Boolean(tauriBackend?.profile);
	const remotePushApi = useRef<RemotePushApi | null>(null);
	const pushRegistration = useRef<ReturnType<
		typeof startRemotePushRegistration
	> | null>(null);
	const tapListener = useRef<RemotePushListener | null>(null);
	const deviceId = useRef<string | null>(null);
	const [nativePushTarget, setNativePushTarget] = useState<{
		id: string;
		scope: string;
	}>();
	const [pushDeviceId, setPushDeviceId] = useState<string | null>(null);
	const [remotePushPluginState, setRemotePushPluginState] =
		useState<RemotePushPluginState>("loading");
	const [remotePushPreferenceEnabled, setRemotePushPreferenceEnabled] =
		useState(isRemotePushPreferenceEnabled);
	const [remotePushActivation, setRemotePushActivation] = useState(0);
	const pushConfig = hub.hub?.push_notifications;
	const handleTapRef = useRef<(notification: RemotePushPayload) => void>(
		() => {},
	);

	const storeNotification = useCallback(
		async ({
			title,
			description,
			icon,
			link,
			appIdOverride,
			sourceRunId,
			sourceNodeId,
			notificationType,
		}: {
			title: string;
			description?: string;
			icon?: string;
			link?: string;
			appIdOverride?: string;
			sourceRunId?: string;
			sourceNodeId?: string;
			notificationType?: "WORKFLOW" | "SYSTEM";
		}) => {
			try {
				const notificationAppId = appIdOverride ?? appId;

				// Keep a local copy only for offline history; when the hub owns
				// persistence the same notification already lives server-side, so writing
				// it locally too would double it in the list and the unread badge.
				if (!hubOwnsPersistenceRef.current) {
					await addLocalNotification({
						userId,
						appId: notificationAppId,
						title,
						description,
						icon,
						link,
						notificationType: notificationType ?? "WORKFLOW",
						sourceRunId,
						sourceNodeId,
					});
				}

				await queryClient.refetchQueries({
					predicate: (query) => {
						const key = query.queryKey[0];
						return (
							key === "getNotifications" ||
							key === "listNotifications" ||
							key === "getInvites" ||
							key === "listMyInvitations"
						);
					},
				});
			} catch (error) {
				console.error(
					"[NotificationProvider] Failed to store local notification:",
					error,
				);
			}
		},
		[appId, queryClient, userId],
	);

	handleTapRef.current = (notification: RemotePushPayload) => {
		if (!matchesBotPushIdentity(notification, pushIdentity.current)) return;
		void storeNotification({
			title: notification.title ?? "Notification",
			description: notification.body,
			icon: remoteNotificationIcon(notification.data),
			link: dataString(notification.data, "link"),
			appIdOverride: dataString(notification.data, "app_id") ?? appId,
			sourceRunId: dataString(notification.data, "source_run_id"),
			sourceNodeId: dataString(notification.data, "source_node_id"),
			notificationType:
				(dataString(notification.data, "notification_type") as
					| "WORKFLOW"
					| "SYSTEM") ?? "SYSTEM",
		});

		const link = dataString(notification.data, "link");
		console.log(
			"[NotificationProvider] handleTap link=",
			link,
			"data=",
			notification.data,
		);
		if (link && typeof window !== "undefined") {
			if (isScriptNavigationUrl(link)) return;
			const appPath = appPathFromNotificationLink(link);
			if (appPath) {
				router.push(appPath);
				return;
			}

			if (link.startsWith("http://") || link.startsWith("https://")) {
				window.open(link, "_blank", "noopener,noreferrer");
				return;
			}

			window.location.assign(link);
		}
	};

	const registerPushTarget = useCallback(
		async (token: string, signal: AbortSignal) => {
			const platform = detectPushPlatform();
			if (
				!remotePushApi.current ||
				!backend?.profile ||
				!currentUser ||
				!canUseRemotePushForPlatform(pushConfig, platform) ||
				!platform
			) {
				return;
			}

			if (!deviceId.current) {
				deviceId.current = await getPushDeviceId();
			}

			const nativeScope = JSON.stringify([
				getApiOrigin(backend.profile),
				backend.profile.id,
				currentUser.profile.sub,
			]);
			const target = await fetcher<{ id: string; success: boolean }>(
				backend.profile,
				"user/push-targets/register",
				{
					method: "POST",
					signal,
					body: JSON.stringify({
						device_id: deviceId.current,
						platform,
						token,
						device_name:
							typeof navigator !== "undefined"
								? navigator.userAgent
								: undefined,
						channel_id: pushConfig?.channel_id,
						metadata: {
							native_scope: nativeScope,
							app_id: appId,
							platform,
							provider: pushConfig?.provider,
						},
					}),
				},
				authContext,
			);
			if (!signal.aborted) {
				if (target?.success && target.id)
					setNativePushTarget({ id: target.id, scope: nativeScope });
				window.dispatchEvent(
					new globalThis.Event(REMOTE_PUSH_REGISTRATION_EVENT),
				);
			}
		},
		[appId, authContext, backend?.profile, currentUser, pushConfig],
	);

	useEffect(() => {
		if (
			!nativePushTarget ||
			!backend?.profile ||
			!isAuthenticated ||
			detectPushPlatform() !== "IOS"
		)
			return;
		const scope = JSON.stringify([
			getApiOrigin(backend.profile),
			backend.profile.id,
			currentUser?.profile.sub,
		]);
		if (nativePushTarget.scope !== scope) return;
		const activityProfile = backend.profile;
		let active = true;
		let running = false;
		const register = createBotActivityRegistrar();
		const sync = async () => {
			if (!active || running) return;
			running = true;
			try {
				const tokens = await invoke<NativeBotActivityToken[]>(
					"native_bot_activity_tokens",
				);
				if (!active) return;
				await register(
					scope,
					nativePushTarget.id,
					tokens,
					async (token) => {
						await fetcher(
							activityProfile,
							`bots/${encodeURIComponent(token.botId)}/live-activities`,
							{
								method: "POST",
								body: JSON.stringify({
									activity_id: token.activityId,
									turn_id: token.turnId,
									push_target_id: nativePushTarget.id,
									push_token: token.pushToken,
									native_scope: token.scope,
								}),
							},
							authContext,
						);
					},
					() => active,
					async (token) => {
						await fetcher(
							activityProfile,
							`bots/${encodeURIComponent(token.botId)}/live-activities/${encodeURIComponent(token.activityId)}?push_target_id=${encodeURIComponent(nativePushTarget.id)}`,
							{ method: "DELETE" },
							authContext,
						);
					},
				);
			} catch {
				/* Token registration retries on resume or the next status update. */
			} finally {
				running = false;
			}
		};
		const onUpdate = () => {
			void sync();
		};
		const listener = listen("native-action", onUpdate);
		window.addEventListener("focus", onUpdate);
		const timer = window.setInterval(onUpdate, 30_000);
		onUpdate();
		return () => {
			active = false;
			clearInterval(timer);
			window.removeEventListener("focus", onUpdate);
			void listener.then((off) => off()).catch(() => {});
		};
	}, [
		nativePushTarget,
		backend?.profile,
		authContext,
		isAuthenticated,
		currentUser?.profile.sub,
	]);

	useEffect(() => {
		let cancelled = false;

		const initNotifications = async () => {
			const nextDeviceId = await getPushDeviceId();
			if (cancelled) {
				return;
			}
			deviceId.current = nextDeviceId;
			setPushDeviceId(nextDeviceId);

			try {
				const api = await loadNotificationPlugin();
				if (cancelled) {
					return;
				}
				if (api) {
					notificationApi.current = api;
					let granted = await api.isPermissionGranted();
					if (!granted) {
						const permission = await api.requestPermission();
						granted = permission === "granted";
					}
					permissionGranted.current = granted;
				}
			} catch (e) {
				// Notification plugin not available (e.g., in dev mode or unsupported platform)
				console.log(
					"[NotificationProvider] Desktop notifications not available:",
					e,
				);
			}

			try {
				const api = await loadRemotePushPlugin();
				if (cancelled) {
					return;
				}
				remotePushApi.current = api;
				setRemotePushPluginState(api ? "available" : "unavailable");
			} catch (error) {
				if (cancelled) {
					return;
				}
				setRemotePushPluginState("unavailable");
				console.log(
					"[NotificationProvider] Remote push plugin not available:",
					error,
				);
			}

			// Register the tap listener as early as possible - independent of
			// auth state - so taps that arrive before authentication is
			// hydrated (or before the auth-gated effect runs) still navigate.
			if (remotePushApi.current && !tapListener.current) {
				try {
					const listener = await remotePushApi.current.onNotificationTapped(
						(notification) => {
							if (cancelled) return;
							console.log(
								"[NotificationProvider] live tap fired",
								notification,
							);
							handleTapRef.current(notification);
						},
					);
					if (cancelled) {
						await listener.unregister();
						return;
					}
					tapListener.current = listener;
					console.log("[NotificationProvider] tap listener registered");
				} catch (error) {
					if (cancelled) return;
					// The JS module imports on every platform, so a missing native
					// command is the first proof the plugin is not actually there
					// (desktop dev builds). Drop the handle so later runs of this
					// effect stop retrying a command that cannot exist.
					if (isMissingPluginCommand(error)) {
						remotePushApi.current = null;
						setRemotePushPluginState("unavailable");
						console.log(
							"[NotificationProvider] Remote push plugin not registered on this platform",
						);
					} else {
						console.warn(
							"[NotificationProvider] Failed to register tap listener:",
							error,
						);
					}
				}
			}

			// Drain any cold-start tap captured natively before the JS bundle
			// loaded. On iOS, when the app is launched from a tap, the plugin
			// flushes its `notification-tapped` event before any JS listener
			// can register - so the event is lost. The native bridge persists
			// the userInfo to UserDefaults; this call retrieves and clears it.
			try {
				const pending = await invoke<Record<string, unknown> | null>(
					"get_pending_notification_tap",
				);
				console.log("[NotificationProvider] cold-start tap pending=", pending);
				if (pending && typeof pending === "object") {
					const payload = normalizeColdStartPayload(pending);
					console.log(
						"[NotificationProvider] cold-start normalized payload=",
						payload,
					);
					handleTapRef.current(payload);
				}
			} catch (error) {
				console.log(
					"[NotificationProvider] get_pending_notification_tap failed:",
					error,
				);
			}
		};

		initNotifications();

		return () => {
			cancelled = true;
			const listener = tapListener.current;
			tapListener.current = null;
			if (listener) {
				void Promise.resolve(listener.unregister());
			}
		};
	}, []);

	useEffect(() => {
		if (typeof window === "undefined") {
			return;
		}

		const handlePreferenceChange = () => {
			const enabled = isRemotePushPreferenceEnabled();
			setRemotePushPreferenceEnabled(enabled);
			// A failed disable can roll back in the same React batch. Restart even
			// when the final preference equals its previous value.
			if (enabled) setRemotePushActivation((revision) => revision + 1);
			else pushRegistration.current?.stop();
		};

		window.addEventListener(
			REMOTE_PUSH_PREFERENCE_EVENT,
			handlePreferenceChange,
		);
		return () => {
			window.removeEventListener(
				REMOTE_PUSH_PREFERENCE_EVENT,
				handlePreferenceChange,
			);
		};
	}, []);

	// biome-ignore lint/correctness/useExhaustiveDependencies: Activation restarts registration after a batched preference rollback, even when the final enabled value is unchanged.
	useEffect(() => {
		const platform = detectPushPlatform();
		if (
			!isAuthenticated ||
			!backend?.profile ||
			!currentUser ||
			!pushDeviceId ||
			!remotePushPreferenceEnabled ||
			remotePushPluginState === "loading"
		) {
			return;
		}

		if (
			remotePushPluginState !== "available" ||
			!remotePushApi.current ||
			!pushConfig ||
			!platform ||
			!canUseRemotePushForPlatform(pushConfig, platform)
		) {
			return;
		}

		const abort = new AbortController();
		const registration = startRemotePushRegistration({
			api: remotePushApi.current,
			register: (token) => registerPushTarget(token, abort.signal),
			onError: (error) => {
				console.warn(
					"[NotificationProvider] Push registration failed; retrying:",
					error,
				);
			},
			onNotification: async (notification) => {
				if (
					abort.signal.aborted ||
					!matchesBotPushIdentity(notification, pushIdentity.current)
				)
					return;
				await storeNotification({
					title: notification.title ?? "Notification",
					description: notification.body,
					icon: remoteNotificationIcon(notification.data),
					link: dataString(notification.data, "link"),
					appIdOverride: dataString(notification.data, "app_id") ?? appId,
					sourceRunId: dataString(notification.data, "source_run_id"),
					sourceNodeId: dataString(notification.data, "source_node_id"),
					notificationType:
						(dataString(notification.data, "notification_type") as
							| "WORKFLOW"
							| "SYSTEM") ?? "SYSTEM",
				});
				await settleAvailability();
				if (
					!abort.signal.aborted &&
					matchesBotPushIdentity(notification, pushIdentity.current) &&
					shouldPresentUserNotification(
						availabilityRef.current,
						localAvailabilityRef.current,
						remoteNotificationPriority(notification.data),
					) &&
					shouldShowRemotePushToast(platform)
				) {
					showNotificationToast(
						notification.title ?? "Notification",
						notification.body,
						remoteNotificationIcon(notification.data),
						dataString(notification.data, "app_id") ?? appId,
					);
				}
			},
		});
		const handle = {
			refresh: registration.refresh,
			stop: () => {
				registration.stop();
				abort.abort();
			},
		};
		pushRegistration.current = handle;
		const refresh = () => {
			if (document.visibilityState !== "hidden") registration.refresh();
		};
		window.addEventListener("online", refresh);
		window.addEventListener("focus", refresh);
		document.addEventListener("visibilitychange", refresh);
		// Keep an active installation eligible even when its FCM token is unchanged.
		const heartbeat = window.setInterval(refresh, 24 * 60 * 60 * 1000);

		return () => {
			handle.stop();
			if (pushRegistration.current === handle) pushRegistration.current = null;
			window.clearInterval(heartbeat);
			window.removeEventListener("online", refresh);
			window.removeEventListener("focus", refresh);
			document.removeEventListener("visibilitychange", refresh);
		};
	}, [
		isAuthenticated,
		currentUser,
		backend?.profile,
		pushConfig,
		appId,
		pushDeviceId,
		remotePushPreferenceEnabled,
		remotePushActivation,
		remotePushPluginState,
		registerPushTarget,
		storeNotification,
	]);

	useEffect(() => {
		const subscriptions: (Promise<UnlistenFn> | undefined)[] = [];

		const handleNotificationBatch = async (
			events: IIntercomEvent[],
			notificationAppId?: string,
		) => {
			for (const event of events) {
				const notification = event.payload as INotificationEvent;
				const targetUserSub = notification.target_user_sub?.trim();
				const normalizedTargetUserSub =
					targetUserSub && targetUserSub !== LOCAL_EXECUTION_SUB
						? targetUserSub
						: undefined;
				const isCurrentUserTarget =
					!normalizedTargetUserSub || normalizedTargetUserSub === userId;

				if (!isCurrentUserTarget) {
					continue;
				}

				// Store locally for immediate/offline desktop history only.
				// Remote persistence is owned by notification nodes.
				await storeNotification({
					title: notification.title,
					description: notification.description,
					icon: notification.icon,
					link: notification.link,
					appIdOverride: notificationAppId,
					sourceRunId: notification.source_run_id,
					sourceNodeId: notification.source_node_id,
				});

				await settleAvailability();
				if (
					!shouldPresentUserNotification(
						availabilityRef.current,
						localAvailabilityRef.current,
						"routine",
					) ||
					isBotChatFocused(notification.link)
				)
					continue;

				if (
					notificationApi.current &&
					permissionGranted.current &&
					notification.show_desktop
				) {
					try {
						await presentLocalNotification(notification, {
							isIOS: detectPushPlatform() === "IOS",
							prepareAttachment: (source) =>
								invoke<string>("prepare_notification_attachment", { source }),
							send: notificationApi.current.sendNotification,
						});
						continue;
					} catch {
						// The native permission may have changed since startup.
					}
				}
				showNotificationToast(
					notification.title,
					notification.description,
					notification.icon,
					notificationAppId ?? appId,
				);
			}
		};

		const handleWindowNotification = (event: globalThis.Event) => {
			const detail = (event as CustomEvent<FlowNotificationBatchDetail>).detail;
			if (!detail) {
				return;
			}

			void handleNotificationBatch(detail.events, detail.appId ?? appId);
		};

		const unlistenFn = listen(
			"flow_notification",
			async (events: Event<IIntercomEvent[]>) => {
				await handleNotificationBatch(events.payload, appId);
			},
		);

		subscriptions.push(unlistenFn);
		window.addEventListener(
			FLOW_NOTIFICATION_EVENT,
			handleWindowNotification as EventListener,
		);

		return () => {
			window.removeEventListener(
				FLOW_NOTIFICATION_EVENT,
				handleWindowNotification as EventListener,
			);
			(async () => {
				for await (const subscription of subscriptions) {
					if (subscription) subscription();
				}
			})();
		};
	}, [userId, appId, storeNotification, settleAvailability]);

	return null;
}
