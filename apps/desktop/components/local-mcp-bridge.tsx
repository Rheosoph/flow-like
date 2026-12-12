"use client";

import {
	forgetCachedProfileDraft,
	workspaceProfileDraftScope,
} from "@flow-like/flow-like-ui/components/settings/profile/profile-draft";
import { useBackend } from "@flow-like/flow-like-ui/state/backend-state";
import { useQueryClient } from "@tanstack/react-query";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";
import { useAuth } from "react-oidc-context";
import { appsDB } from "../lib/apps-db";
import {
	LOCAL_MCP_UI_HANDLERS,
	type LocalMcpUiContext,
} from "../lib/local-mcp-ui/handlers";
import { LocalMcpHost } from "./local-mcp-host";

const UI_REQUEST_EVENT = "local-mcp://ui-request";
const PROFILES_CHANGED_EVENT = "local-mcp://profiles-changed";
const MAIN_WINDOW = "main";

interface ProfilesChanged {
	readonly deleted?: { readonly id: string; readonly hub: string };
}

interface UiRequest {
	readonly requestId: string;
	readonly operation: string;
	readonly args: unknown;
	readonly deadlineAtMs: number;
}

type Answer =
	| { phase: "ack" }
	| { phase: "ok"; value: unknown }
	| { phase: "error"; message: string };

function respond(requestId: string, answer: Answer) {
	return invoke("local_mcp_ui_respond", {
		requestId,
		phase: answer.phase,
		value: answer.phase === "ok" ? (answer.value ?? null) : null,
		message: answer.phase === "error" ? answer.message : null,
	}).catch((error) =>
		console.warn("[local-mcp] could not answer request", requestId, error),
	);
}

function argsRecord(args: unknown): Record<string, unknown> {
	return args && typeof args === "object" && !Array.isArray(args)
		? (args as Record<string, unknown>)
		: {};
}

/**
 * The main window's side of the desktop's local MCP server: it runs the operations only the
 * webview can (device management over unlocked keys) and pushes profile changes made through
 * MCP to the hub with the regular profile sync.
 */
export function LocalMcpBridge() {
	const backend = useBackend();
	const queryClient = useQueryClient();
	const auth = useAuth();
	const [isMain, setIsMain] = useState(false);
	const context = useRef({
		backend,
		queryClient,
		accessToken: "",
		subject: undefined as string | undefined,
		issuer: undefined as string | undefined,
	});
	context.current = {
		backend,
		queryClient,
		accessToken: auth.user?.access_token ?? "",
		subject: auth.user?.profile.sub,
		issuer: auth.user?.profile.iss,
	};

	useEffect(() => {
		let disposed = false;
		const unlisteners: Array<() => void> = [];
		void (async () => {
			const { getCurrentWebview } = await import("@tauri-apps/api/webview");
			if (disposed || getCurrentWebview().label !== MAIN_WINDOW) return;
			setIsMain(true);
			const subscriptions = await Promise.all([
				listen<ProfilesChanged>(PROFILES_CHANGED_EVENT, async ({ payload }) => {
					const { queryClient, subject, issuer } = context.current;
					const deleted = payload?.deleted;
					if (deleted) {
						forgetCachedProfileDraft(
							workspaceProfileDraftScope(
								"desktop",
								subject,
								process.env.NEXT_PUBLIC_API_URL ?? deleted.hub ?? issuer,
							),
							deleted.id,
						);
						await appsDB.shortcuts
							.where("profileId")
							.equals(deleted.id)
							.delete()
							.catch((error) =>
								console.warn("[local-mcp] shortcut cleanup failed", error),
							);
					}
					await queryClient.invalidateQueries();
					window.dispatchEvent(new CustomEvent("flow-like:profile-sync"));
				}),
				listen<UiRequest>(UI_REQUEST_EVENT, async ({ payload }) => {
					const handler = LOCAL_MCP_UI_HANDLERS[payload.operation];
					await respond(payload.requestId, { phase: "ack" });
					if (!handler) {
						await respond(payload.requestId, {
							phase: "error",
							message: `This Flow-Like window does not know the operation '${payload.operation}'. Update the desktop app.`,
						});
						return;
					}
					const controller = new AbortController();
					const timer = setTimeout(
						() => controller.abort(),
						Math.max(0, payload.deadlineAtMs - Date.now()),
					);
					const { backend, queryClient, accessToken } = context.current;
					const handlerContext: LocalMcpUiContext = {
						backend,
						queryClient,
						accessToken: accessToken || undefined,
						signal: controller.signal,
					};
					try {
						const value = await handler(
							argsRecord(payload.args),
							handlerContext,
						);
						await respond(payload.requestId, { phase: "ok", value });
					} catch (error) {
						await respond(payload.requestId, {
							phase: "error",
							message: error instanceof Error ? error.message : String(error),
						});
					} finally {
						clearTimeout(timer);
					}
				}),
			]);
			if (disposed) for (const stop of subscriptions) stop();
			else unlisteners.push(...subscriptions);
		})();
		return () => {
			disposed = true;
			for (const stop of unlisteners) stop();
		};
	}, []);

	return isMain ? <LocalMcpHost /> : null;
}
