/** What Home opens on: the chat start page or the customizable dashboard. */
export type HomeMode = "chat" | "dashboard";

/** A phone's bottom tabs: the two Home modes, and the apps, which Home never opens on by itself. */
export type PhoneHomeTab = HomeMode | "apps";

export const DEFAULT_HOME_MODE: HomeMode = "chat";
export const HOME_MODE_PARAM = "mode";
export const HOME_BOT_PARAM = "bot";
export const HOME_MODE_CHANGED = "flow-like:home-mode-changed";
const APPS_TAB = "apps";
export const PHONE_APPS_HREF = `/?${HOME_MODE_PARAM}=${APPS_TAB}`;

const PREFIX = "flow-like:home-mode:v1:";

export function parseHomeMode(
	value: string | null | undefined,
): HomeMode | null {
	return value === "chat" || value === "dashboard" ? value : null;
}

/** `?mode=apps` shows the Apps tab; every other value shows the Home mode. */
export function phoneHomeTab(
	param: string | null | undefined,
	mode: HomeMode,
): PhoneHomeTab {
	return param === APPS_TAB ? APPS_TAB : mode;
}

/** The choice is kept per profile, as each profile has its own Home. */
export function homeModeKey(profileId: string): string {
	return PREFIX + profileId;
}

export function readHomeMode(profileId: string): HomeMode | null {
	try {
		return parseHomeMode(localStorage.getItem(homeModeKey(profileId)));
	} catch {
		return null;
	}
}

export function writeHomeMode(profileId: string, mode: HomeMode): void {
	try {
		localStorage.setItem(homeModeKey(profileId), mode);
		window.dispatchEvent(new CustomEvent(HOME_MODE_CHANGED));
	} catch {
		/* Without storage the switch still applies until the page reloads. */
	}
}

/** A `?mode=` link wins over the remembered choice, which wins over the default. */
export function resolveHomeMode(
	param: string | null | undefined,
	remembered: HomeMode | null,
): HomeMode {
	return parseHomeMode(param) ?? remembered ?? DEFAULT_HOME_MODE;
}

/** The URL after the person switches modes: `mode` goes, so the remembered choice applies. */
export function withoutHomeMode(search: string): string {
	const params = new URLSearchParams(search);
	params.delete(HOME_MODE_PARAM);
	const query = params.toString();
	return query ? `?${query}` : "";
}
