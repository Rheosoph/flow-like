"use client";

import { useTranslation } from "@flow-like/locales";
import { useLiveQuery } from "dexie-react-hooks";
import { useCallback, useEffect, useMemo, useRef } from "react";
import {
	configNavDb,
	readConfigHabits,
	recordConfigVisit,
	saveConfigPins,
} from "../../../db/config-nav-db";
import {
	CONFIG_ROUTES,
	type INavigationItemState,
} from "../../../lib/config-nav";
import {
	type SectionAnchor,
	type SectionHabit,
	defaultPins,
	resolvePins,
} from "../../../lib/config-sections";

const NO_HABITS: SectionHabit[] = [];
const NO_RECENT: string[] = [];

function warn(action: string) {
	return (error: unknown) =>
		console.warn(`Config section ${action} could not be saved`, error);
}

export interface ConfigNavState {
	pins: string[];
	recent: string[];
	habits: SectionHabit[];
	setPins: (pins: readonly string[]) => void;
}

/**
 * Pins, recent sections and "usually next" habits for one app on this device.
 * Opening a section records it, and the step from the previous one.
 */
export function useConfigNav({
	appId,
	items,
	activeHref,
	developerMode,
	sellsInStore,
}: Readonly<{
	appId: string | null;
	items: readonly INavigationItemState[];
	activeHref: string | undefined;
	developerMode: boolean;
	sellsInStore: boolean;
}>): ConfigNavState {
	const row = useLiveQuery(
		async () => (appId ? ((await configNavDb.apps.get(appId)) ?? null) : null),
		[appId],
	);
	const habits =
		useLiveQuery(
			async () =>
				activeHref
					? (await readConfigHabits(activeHref)).map(({ to, count }) => ({
							to,
							count,
						}))
					: NO_HABITS,
			[activeHref],
		) ?? NO_HABITS;

	const defaults = useMemo(
		() => defaultPins(items, { developerMode, sellsInStore }),
		[items, developerMode, sellsInStore],
	);
	const pins = useMemo(
		() => resolvePins(row?.pins, items, defaults),
		[row?.pins, items, defaults],
	);

	const setPins = useCallback(
		(next: readonly string[]) => {
			if (appId) saveConfigPins(appId, next).catch(warn("pins"));
		},
		[appId],
	);

	const previous = useRef<{ appId: string; href: string } | null>(null);
	useEffect(() => {
		if (!appId || !activeHref) return;
		const from =
			previous.current?.appId === appId ? previous.current.href : null;
		previous.current = { appId, href: activeHref };
		recordConfigVisit(appId, from, activeHref).catch(warn("visit"));
	}, [appId, activeHref]);

	return { pins, recent: row?.recent ?? NO_RECENT, habits, setPins };
}

/** Parts of a section that search finds by name, such as the danger zone. */
export function useSectionAnchors(): SectionAnchor[] {
	const { t } = useTranslation("settings");
	return useMemo(() => {
		const settings = CONFIG_ROUTES.settings;
		const listing = CONFIG_ROUTES.listing;
		return [
			{ section: settings, hash: "access", label: t("access", "Access") },
			{
				section: settings,
				hash: "access",
				label: t("configShell.anchorVisibility", "Visibility"),
			},
			{ section: settings, hash: "sharing", label: t("sharing", "Sharing") },
			{ section: settings, hash: "status", label: t("status", "Status") },
			{
				section: settings,
				hash: "usage",
				label: t("projectSettings.usageLimit", "Usage limit"),
			},
			{
				section: settings,
				hash: "danger",
				label: t("dangerZone", "Danger zone"),
			},
			{
				section: listing,
				hash: "basics",
				label: t("listingPage.basics", "Basics"),
			},
			{
				section: listing,
				hash: "discovery",
				label: t("listingPage.discovery", "Discovery"),
			},
			{
				section: listing,
				hash: "release-notes",
				label: t("listingPage.releaseNotes", "Release notes"),
			},
			{
				section: listing,
				hash: "store-page",
				label: t("store:showcaseSettingTitle", "Store page"),
			},
		];
	}, [t]);
}
