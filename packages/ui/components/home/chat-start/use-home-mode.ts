"use client";

import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useCallback, useSyncExternalStore } from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import { useBackend, useBackendReady } from "../../../state/backend-state";
import {
	HOME_BOT_PARAM,
	HOME_MODE_CHANGED,
	HOME_MODE_PARAM,
	type HomeMode,
	type PhoneHomeTab,
	parseHomeMode,
	phoneHomeTab,
	readHomeMode,
	resolveHomeMode,
	withoutHomeMode,
	writeHomeMode,
} from "./home-mode";

function subscribe(onChange: () => void) {
	window.addEventListener(HOME_MODE_CHANGED, onChange);
	window.addEventListener("storage", onChange);
	return () => {
		window.removeEventListener(HOME_MODE_CHANGED, onChange);
		window.removeEventListener("storage", onChange);
	};
}

/** The current profile's id; null until it is known, empty when it can't be read. */
function useHomeProfileId(): string | null {
	const backend = useBackend();
	const ready = useBackendReady();
	const settings = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
		ready && !backend.profile,
	);
	if (backend.profile?.id) return backend.profile.id;
	if (settings.data) return settings.data.hub_profile.id ?? "";
	return settings.isError ? "" : null;
}

/**
 * The Home mode for the current profile: `?mode=` when the link names one, else the person's last
 * choice on this device, else Chat. Null while the profile, and so its choice, is still unknown.
 * Switching remembers the choice and drops `?mode=` from the URL.
 */
export function useHomeMode(): {
	mode: HomeMode | null;
	/** The phone's bottom tab: the mode, or Apps for `?mode=apps`. */
	tab: PhoneHomeTab | null;
	setMode: (mode: HomeMode) => void;
	/** `?bot=`, the bot the chat start page opens with. */
	botParam: string | null;
} {
	const params = useSearchParams();
	const router = useRouter();
	const pathname = usePathname();
	const profileId = useHomeProfileId();
	const remembered = useSyncExternalStore(
		subscribe,
		() => (profileId === null ? null : readHomeMode(profileId)),
		() => null,
	);
	const linked = params?.get(HOME_MODE_PARAM) ?? null;
	const setMode = useCallback(
		(next: HomeMode) => {
			writeHomeMode(profileId ?? "", next);
			if (linked !== null)
				router.replace(
					`${pathname ?? "/"}${withoutHomeMode(params?.toString() ?? "")}`,
				);
		},
		[profileId, linked, router, pathname, params],
	);
	const known = parseHomeMode(linked) !== null || profileId !== null;
	const mode = known ? resolveHomeMode(linked, remembered) : null;
	return {
		mode,
		tab: mode ? phoneHomeTab(linked, mode) : null,
		setMode,
		botParam: params?.get(HOME_BOT_PARAM) ?? null,
	};
}
