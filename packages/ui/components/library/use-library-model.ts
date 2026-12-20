"use client";

import { useQueryClient } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { useCallback, useMemo } from "react";
import { useInvalidateInvoke, useInvoke } from "../../hooks/use-invoke";
import { APP_CATEGORY_ORDER } from "../../lib/category-meta";
import { emitGuideEvent } from "../../lib/guide/guide-events";
import { asArray, isRecord } from "../../lib/response-shape";
import { nowSystemTime } from "../../lib/time/now";
import { useBackend } from "../../state/backend-state";
import { type SuiteGroup, buildSections } from "./library-layout";
import type { LibraryPrefs } from "./library-quick-settings";
import { suiteName } from "./library-suite";
import type { LibraryItem, SortMode } from "./library-types";
import {
	appPairs,
	sortItems,
	sortItemsByRank,
	toLibraryItem,
} from "./library-types";

interface ProfileEntry extends LibraryPrefs {
	favorite_order?: number | null;
	pinned_order?: number | null;
}

/**
 * The current profile's library entries and the pin/favorite flags quick
 * settings read and write. Shared by the library and the phone Apps tab.
 */
export function useLibraryPrefs() {
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	const currentProfile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);

	const profileAppMap = useMemo(() => {
		const map = new Map<string, ProfileEntry>();
		for (const a of asArray(currentProfile.data?.hub_profile?.apps)) {
			map.set(a.app_id, {
				favorite: a.favorite,
				pinned: a.pinned,
				favorite_order: a.favorite_order,
				pinned_order: a.pinned_order,
			});
		}
		return map;
	}, [currentProfile.data]);

	const prefsOf = useCallback(
		(appId: string): LibraryPrefs => ({
			pinned: profileAppMap.get(appId)?.pinned ?? false,
			favorite: profileAppMap.get(appId)?.favorite ?? false,
		}),
		[profileAppMap],
	);

	const setPrefs = useCallback(
		async (appId: string, prefs: LibraryPrefs) => {
			if (!currentProfile.data) return;
			const existing = profileAppMap.get(appId);
			await backend.userState.updateProfileApp(
				currentProfile.data,
				{
					app_id: appId,
					pinned: prefs.pinned,
					favorite: prefs.favorite,
					pinned_order: prefs.pinned ? (existing?.pinned_order ?? null) : null,
					favorite_order: prefs.favorite
						? (existing?.favorite_order ?? null)
						: null,
				},
				"Upsert",
			);
			await Promise.all([
				currentProfile.refetch(),
				invalidate(backend.userState.getProfile, []),
			]);
		},
		[currentProfile, profileAppMap, backend.userState, invalidate],
	);

	return { currentProfile, profileAppMap, prefsOf, setPrefs };
}

/**
 * Everything the library shows, derived from three queries: the profile (which
 * apps are in the library, pinned, favorite), the apps, and the suites.
 */
export function useLibraryModel({
	visibilityMode,
	sortMode,
}: Readonly<{ visibilityMode: boolean; sortMode: SortMode }>) {
	const backend = useBackend();
	const { currentProfile, profileAppMap, prefsOf, setPrefs } =
		useLibraryPrefs();
	const apps = useInvoke(backend.appState.getApps, backend.appState, []);
	const myGroups = useInvoke(
		backend.appState.getMyGroups,
		backend.appState,
		[],
	);

	const activeAppIds = useMemo(
		() => new Set(profileAppMap.keys()),
		[profileAppMap],
	);

	const allAvailableItems = useMemo(() => {
		const map = new Map<string, LibraryItem>();
		for (const [app, meta] of appPairs(apps.data)) {
			if (meta) map.set(app.id, toLibraryItem(app, meta));
		}
		return Array.from(map.values());
	}, [apps.data]);

	const allItems = useMemo(
		() =>
			currentProfile.data
				? allAvailableItems.filter((item) => activeAppIds.has(item.id))
				: [],
		[allAvailableItems, activeAppIds, currentProfile.data],
	);

	const itemsForDisplay = visibilityMode ? allAvailableItems : allItems;

	const ranked = useCallback(
		(flag: "pinned" | "favorite", order: "pinned_order" | "favorite_order") =>
			visibilityMode
				? []
				: sortItemsByRank(
						allItems.filter((item) => profileAppMap.get(item.id)?.[flag]),
						(id) => profileAppMap.get(id)?.[order],
						sortMode,
					),
		[visibilityMode, allItems, profileAppMap, sortMode],
	);
	const pinnedItems = useMemo(() => ranked("pinned", "pinned_order"), [ranked]);
	const favoriteItems = useMemo(
		() => ranked("favorite", "favorite_order"),
		[ranked],
	);

	// A suite owns its member apps: they show inside the suite, not loose in a category.
	const suiteGroups = useMemo<SuiteGroup[]>(() => {
		const byId = new Map(itemsForDisplay.map((item) => [item.id, item]));
		return asArray(myGroups.data)
			.filter((group) => isRecord(group) && typeof group.id === "string")
			.map((group) => ({
				group,
				items: sortItems(
					asArray(group.members)
						.map((member) => byId.get(member?.app_id))
						.filter((item): item is LibraryItem => item !== undefined),
					sortMode,
				),
			}))
			.filter((suite) => suite.items.length > 0)
			.sort((a, b) => suiteName(a, "").localeCompare(suiteName(b, "")));
	}, [myGroups.data, itemsForDisplay, sortMode]);

	const sections = useMemo(() => {
		const claimed = new Set(
			suiteGroups.flatMap((suite) => suite.items.map((item) => item.id)),
		);
		return buildSections({
			pinned: pinnedItems,
			items: sortItems(
				itemsForDisplay.filter((item) => !claimed.has(item.id)),
				sortMode,
			),
			suites: suiteGroups,
			categoryOf: (item) => item.app.primary_category ?? "Other",
			categoryOrder: APP_CATEGORY_ORDER,
		});
	}, [suiteGroups, pinnedItems, itemsForDisplay, sortMode]);

	const toggleInLibrary = useCallback(
		async (appId: string) => {
			if (!currentProfile.data) return;
			await backend.userState.updateProfileApp(
				currentProfile.data,
				{ app_id: appId, favorite: false, pinned: false },
				activeAppIds.has(appId) ? "Remove" : "Upsert",
			);
			await currentProfile.refetch();
		},
		[currentProfile, activeAppIds, backend.userState],
	);

	const refetchApps = useCallback(async () => {
		await apps.refetch();
	}, [apps]);

	const refetchAll = useCallback(async () => {
		await Promise.all([apps.refetch(), myGroups.refetch()]);
	}, [apps, myGroups]);

	return {
		isLoading: apps.isLoading || currentProfile.isLoading,
		profile: currentProfile,
		apps,
		profileAppMap,
		activeAppIds,
		allAvailableItems,
		allItems,
		itemsForDisplay,
		pinnedItems,
		favoriteItems,
		suiteGroups,
		sections,
		toggleInLibrary,
		prefsOf,
		setPrefs,
		refetchApps,
		refetchAll,
	};
}

export type LibraryModel = ReturnType<typeof useLibraryModel>;

/** Creates an app, adds it to the library and opens its first board. */
export function useCreateProject(model: LibraryModel) {
	const backend = useBackend();
	const queryClient = useQueryClient();
	const router = useRouter();
	const { profile, apps } = model;

	return useCallback(
		async (projectName: string, isOnline: boolean) => {
			if (!profile.data) {
				throw new Error("Profile is not ready yet");
			}

			const meta = {
				name: projectName,
				description: `Coding project: ${projectName}`,
				tags: ["coding", "development"],
				use_case: "Development",
				created_at: nowSystemTime(),
				updated_at: nowSystemTime(),
				preview_media: [],
			};

			const app = await backend.appState.createApp(meta, [], isOnline);
			await backend.userState.updateProfileApp(
				profile.data,
				{ app_id: app.id, favorite: false, pinned: false },
				"Upsert",
			);

			emitGuideEvent("library:app-created");
			const boards = await backend.boardState.getBoardSummaries(app.id);
			const firstBoard = boards?.[0];

			queryClient.invalidateQueries();
			await Promise.all([apps.refetch(), profile.refetch()]);

			if (firstBoard) {
				router.push(`/flow?id=${firstBoard.id}&app=${app.id}`);
			} else {
				router.push(`/library/config?id=${app.id}`);
			}
		},
		[
			apps,
			backend.appState,
			backend.boardState,
			backend.userState,
			profile,
			queryClient,
			router,
		],
	);
}
