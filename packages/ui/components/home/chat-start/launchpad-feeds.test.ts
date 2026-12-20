import { expect, test } from "bun:test";
import type { IApp } from "../../../lib/schema/app/app";
import type { IMetadata } from "../../../lib/schema/bit/bit";
import {
	type AppPair,
	freshExploreApps,
	pickLearnCourses,
} from "./launchpad-feeds";

const pair = (id: string, name?: string): AppPair => [
	{ id } as IApp,
	name === undefined ? undefined : ({ name } as IMetadata),
];

const course = (
	id: string,
	language: string,
	position: number | null,
	extra: { published?: boolean; name?: string | null } = {},
) => ({
	id,
	language,
	position,
	is_published: extra.published ?? true,
	name: extra.name === undefined ? id : extra.name,
});

test("new apps leave out the person's own and the unnamed, in Explore's order", () => {
	const apps = freshExploreApps(
		[pair("a", "A"), pair("mine", "Mine"), pair("b"), pair("c", "C")],
		new Set(["mine"]),
		5,
	);
	expect(apps.map(([app]) => app.id)).toEqual(["a", "c"]);
});

test("new apps stop at the limit", () => {
	const apps = freshExploreApps(
		[pair("a", "A"), pair("b", "B"), pair("c", "C")],
		new Set(),
		2,
	);
	expect(apps.map(([app]) => app.id)).toEqual(["a", "b"]);
});

test("courses in the person's language come first, in the University's order", () => {
	const picked = pickLearnCourses(
		[
			course("en-late", "en", 5),
			course("de-first", "de", 1),
			course("en-first", "en-US", 2),
			course("en-unordered", "en", null),
		],
		"en-GB",
		3,
	);
	expect(picked.map((row) => row.id)).toEqual([
		"en-first",
		"en-late",
		"en-unordered",
	]);
});

test("without courses in the language, any published course with a name", () => {
	const picked = pickLearnCourses(
		[
			course("draft", "de", 0, { published: false }),
			course("nameless", "de", 1, { name: null }),
			course("de", "de", 2),
		],
		"fr",
		3,
	);
	expect(picked.map((row) => row.id)).toEqual(["de"]);
});
