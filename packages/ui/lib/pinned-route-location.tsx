"use client";

import {
	NavigationPromisesContext,
	PathnameContext,
	SearchParamsContext,
} from "next/dist/shared/lib/hooks-client-context.shared-runtime";
import { type ReactNode, useContext, useMemo } from "react";

/** The values `usePathname()` and `useSearchParams()` are derived from. */
export interface RouteLocation {
	readonly pathname: string;
	readonly searchParams: URLSearchParams;
}

/** The router's location; the object changes only when the location does. */
export function useRouteLocation(): RouteLocation | null {
	const pathname = useContext(PathnameContext);
	const searchParams = useContext(SearchParamsContext);
	return useMemo(
		() =>
			pathname === null || searchParams === null
				? null
				: { pathname, searchParams },
		[pathname, searchParams],
	);
}

/**
 * Answers `usePathname()` and `useSearchParams()` with `location` inside `children`, whatever
 * the router shows. A screen kept mounted while another route is on screen would otherwise
 * read that route's address as its own.
 */
export function PinnedRouteLocation({
	location,
	children,
}: Readonly<{ location: RouteLocation; children: ReactNode }>) {
	return (
		// Development builds answer both hooks from the router's promises when these are set.
		<NavigationPromisesContext.Provider value={null}>
			<PathnameContext.Provider value={location.pathname}>
				<SearchParamsContext.Provider value={location.searchParams}>
					{children}
				</SearchParamsContext.Provider>
			</PathnameContext.Provider>
		</NavigationPromisesContext.Provider>
	);
}
