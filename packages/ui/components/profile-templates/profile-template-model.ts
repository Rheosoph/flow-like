import { createId } from "@paralleldrive/cuid2";
import {
	IConnectionMode,
	type IProfile,
} from "../../lib/schema/profile/profile";

/**
 * Starter profiles carrying this tag are the only ones onboarding offers on iOS and Android.
 * It is set through the editor's mobile switch and never shown as a tag.
 */
export const MOBILE_READY_TAG = "mobile";

const isMobileReadyTag = (tag: string) =>
	tag.trim().toLowerCase() === MOBILE_READY_TAG;

export function isMobileReadyProfile(
	profile: Readonly<{ tags?: readonly string[] | null }>,
): boolean {
	return (profile.tags ?? []).some(isMobileReadyTag);
}

export function visibleProfileTags(
	tags: readonly string[] | null | undefined,
): string[] {
	return (tags ?? []).filter((tag) => !isMobileReadyTag(tag));
}

export function withMobileReadyTag(
	tags: readonly string[],
	mobileReady: boolean,
): string[] {
	const rest = tags.filter((tag) => !isMobileReadyTag(tag));
	return mobileReady ? [...rest, MOBILE_READY_TAG] : rest;
}

export function createProfileTemplate(
	hub = "",
	source?: IProfile,
	secure = true,
): IProfile {
	const now = new Date().toISOString();
	return {
		...source,
		id: createId(),
		name: source ? `${source.name} copy`.slice(0, 120) : "",
		description: source?.description ?? null,
		icon: source?.icon ?? null,
		thumbnail: source?.thumbnail ?? null,
		hub: source?.hub ?? hub,
		secure: source ? (source.secure ?? true) : secure,
		hubs: [...(source?.hubs ?? [])],
		bits: [...(source?.bits ?? [])],
		apps: structuredClone(source?.apps ?? []),
		settings: structuredClone(
			source?.settings ?? { connection_mode: IConnectionMode.Simplebezier },
		),
		theme: source?.theme ? structuredClone(source.theme) : undefined,
		template_bots: structuredClone(source?.template_bots ?? []),
		tags: [...(source?.tags ?? [])],
		interests: [...(source?.interests ?? [])],
		custom_bits: undefined,
		shortcuts: undefined,
		home_layout: null,
		home_default_id: null,
		created: now,
		updated: now,
	};
}

export function prepareProfileTemplate(profile: IProfile): IProfile {
	return {
		...profile,
		name: profile.name.trim(),
		description: profile.description?.trim() || null,
		hub: profile.hub?.trim() ?? "",
		updated: new Date().toISOString(),
	};
}

export function filterProfileTemplates(
	profiles: IProfile[],
	search: string,
	sort: string,
) {
	const needle = search.trim().toLocaleLowerCase();
	return profiles
		.filter((profile) =>
			[
				profile.name,
				profile.description,
				profile.id,
				profile.hub,
				...(profile.tags ?? []),
				...(profile.interests ?? []),
			].some((value) => value?.toLocaleLowerCase().includes(needle)),
		)
		.sort((a, b) =>
			sort === "name"
				? a.name.localeCompare(b.name)
				: (Date.parse(b.updated) || 0) - (Date.parse(a.updated) || 0),
		);
}
