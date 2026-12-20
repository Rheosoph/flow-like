import type { IApp } from "../../../lib/schema/app/app";
import type { IMetadata } from "../../../lib/schema/bit/bit";

export type AppPair = readonly [IApp, IMetadata | undefined];

/** Explore's newest named apps the person does not have yet, in the order Explore gave them. */
export function freshExploreApps(
	pairs: readonly AppPair[],
	owned: ReadonlySet<string>,
	limit: number,
): AppPair[] {
	return pairs
		.filter(([app, metadata]) => !owned.has(app.id) && Boolean(metadata?.name))
		.slice(0, limit);
}

export interface LaunchpadCourseRow {
	readonly id: string;
	readonly language: string;
	readonly is_published: boolean;
	readonly position: number | null;
	readonly name: string | null;
}

function baseLanguage(code: string): string {
	return code.split("-")[0].toLowerCase();
}

/**
 * Published courses with a name, in the person's language when there are any, in the University's
 * order.
 */
export function pickLearnCourses<T extends LaunchpadCourseRow>(
	courses: readonly T[],
	language: string,
	limit: number,
): T[] {
	const named = courses.filter((course) => course.is_published && course.name);
	const wanted = baseLanguage(language);
	const local = named.filter(
		(course) => baseLanguage(course.language) === wanted,
	);
	const order = (course: T) => course.position ?? Number.MAX_SAFE_INTEGER;
	return [...(local.length > 0 ? local : named)]
		.sort((a, b) => order(a) - order(b))
		.slice(0, limit);
}
