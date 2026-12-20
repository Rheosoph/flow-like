"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import type { CourseListItem } from "../../../lib/learn/types";
import { IAppSearchSort } from "../../../lib/schema/app/app-search-query";
import { useBackend } from "../../../state/backend-state";
import { appPairs } from "../../library/library-types";
import { useHomeLibrary } from "../home-content/collections";
import { useHomeScope } from "../home-content/shared";
import { freshExploreApps, pickLearnCourses } from "./launchpad-feeds";

const SEARCH_PAGE = 12;
const COURSE_PAGE = 50;

/** Explore's newest apps the person does not have yet. */
export function useNewExploreApps(limit: number) {
	const backend = useBackend();
	const scope = useHomeScope();
	const library = useHomeLibrary();
	const newest = useQuery({
		queryKey: ["home", ...scope, "launchpad", "newest-apps"],
		queryFn: async () =>
			appPairs(
				await backend.appState.searchApps(
					undefined,
					undefined,
					undefined,
					undefined,
					undefined,
					IAppSearchSort.NewestCreated,
					undefined,
					0,
					SEARCH_PAGE,
				),
			),
		staleTime: 10 * 60_000,
		retry: false,
	});
	const apps = useMemo(() => {
		if (!newest.data || !library.data) return [];
		const owned = new Set(appPairs(library.data).map(([app]) => app.id));
		return freshExploreApps(newest.data, owned, limit);
	}, [newest.data, library.data, limit]);
	return { apps, loading: newest.isLoading || library.isLoading };
}

/** The University's first courses in the person's language. */
export function useLearnCourses(limit: number) {
	const backend = useBackend();
	const { i18n } = useTranslation();
	const language = i18n.resolvedLanguage ?? i18n.language ?? "en";
	const profile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);
	const hubProfile = profile.data?.hub_profile;
	const courses = useQuery({
		queryKey: ["home", "launchpad", "courses", hubProfile?.hub],
		queryFn: () => {
			if (!hubProfile) throw new Error("The profile is not loaded yet");
			return backend.apiState.get<CourseListItem[]>(
				hubProfile,
				`courses?limit=${COURSE_PAGE}`,
			);
		},
		enabled: Boolean(hubProfile),
		staleTime: 10 * 60_000,
		retry: false,
	});
	const picked = useMemo(
		() =>
			Array.isArray(courses.data)
				? pickLearnCourses(courses.data, language, limit)
				: [],
		[courses.data, language, limit],
	);
	return { courses: picked, loading: profile.isLoading || courses.isLoading };
}
