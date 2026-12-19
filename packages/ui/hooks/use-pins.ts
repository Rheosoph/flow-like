"use client";

import { useMutation } from "@tanstack/react-query";
import { useMemo } from "react";
import { withBotHidden } from "../components/bots-tab/bot-visibility-model";
import type { IProfileApp } from "../lib/schema/profile/profile";
import { useBackend } from "../state/backend-state";
import { useInvalidateInvoke, useInvoke } from "./use-invoke";

/** The pinned bots after pinning or unpinning `key`; pinning appends and never reorders a pinned bot. */
export function withBotPinned(
	pinned: readonly string[],
	key: string,
	pin: boolean,
): string[] {
	if (pin && pinned.includes(key)) return [...pinned];
	return withBotHidden(pinned, key, pin);
}

/** The profile app entry after pinning (at the end of `apps`' pin order) or unpinning it. */
export function withAppPinned(
	apps: readonly IProfileApp[],
	appId: string,
	pin: boolean,
): IProfileApp {
	const existing = apps.find((app) => app.app_id === appId);
	const base = existing ?? { app_id: appId, favorite: false, pinned: false };
	if (!pin) return { ...base, pinned: false, pinned_order: null };
	const highest = apps.reduce(
		(max, app) => (app.pinned ? Math.max(max, app.pinned_order ?? 0) : max),
		0,
	);
	return { ...base, pinned: true, pinned_order: highest + 1 };
}

/**
 * The bots the current profile pins to the menu, in order. An entry names a built-in bot by its
 * system key and any other bot by its id (`botVisibilityKey`), like `hidden_bots`.
 */
export function usePinnedBots(): {
	keys: readonly string[];
	isPinned: (key: string) => boolean;
} {
	const backend = useBackend();
	const profile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);
	const pinned = profile.data?.hub_profile.pinned_bots;
	return useMemo(() => {
		const keys = pinned ?? [];
		const set = new Set(keys);
		return { keys, isPinned: (key: string) => set.has(key) };
	}, [pinned]);
}

/** Pins a bot to the menu or unpins it; pinning adds it at the end. */
export function useSetBotPinned() {
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	return useMutation({
		scope: { id: "profile-pinned-bots" },
		mutationFn: async ({ key, pinned }: { key: string; pinned: boolean }) => {
			const profile = await backend.userState.getSettingsProfile();
			const current = profile.hub_profile.pinned_bots ?? [];
			const next = withBotPinned(current, key, pinned);
			if (
				next.length === current.length &&
				next.every((entry, index) => entry === current[index])
			)
				return;
			await backend.userState.updateProfilePinnedBots(profile, next);
		},
		onSettled: () =>
			Promise.all([
				invalidate(backend.userState.getSettingsProfile, []),
				invalidate(backend.userState.getProfile, []),
			]),
	});
}

/** The apps the current profile pins, in pin order. */
export function usePinnedApps(): {
	appIds: readonly string[];
	isPinned: (appId: string) => boolean;
} {
	const backend = useBackend();
	const profile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);
	const apps = profile.data?.hub_profile.apps;
	return useMemo(() => {
		const appIds = (apps ?? [])
			.filter((app) => app.pinned)
			.sort(
				(a, b) =>
					(a.pinned_order ?? Number.MAX_SAFE_INTEGER) -
					(b.pinned_order ?? Number.MAX_SAFE_INTEGER),
			)
			.map((app) => app.app_id);
		const set = new Set(appIds);
		return { appIds, isPinned: (appId: string) => set.has(appId) };
	}, [apps]);
}

/** Pins an app or unpins it; pinning adds it at the end. */
export function useSetAppPinned() {
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	return useMutation({
		scope: { id: "profile-pinned-apps" },
		mutationFn: async ({
			appId,
			pinned,
		}: { appId: string; pinned: boolean }) => {
			const profile = await backend.userState.getSettingsProfile();
			const app = withAppPinned(profile.hub_profile.apps ?? [], appId, pinned);
			await backend.userState.updateProfileApp(profile, app, "Upsert");
		},
		onSettled: () =>
			Promise.all([
				invalidate(backend.userState.getSettingsProfile, []),
				invalidate(backend.userState.getProfile, []),
			]),
	});
}
