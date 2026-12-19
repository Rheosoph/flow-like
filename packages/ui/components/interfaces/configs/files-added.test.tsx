import { expect, test } from "bun:test";
import type { IStorageItem } from "../../../lib/schema/storage/storage-item";
import { subfolderEntries, watchedFolder } from "./files-added";

const item = (location: string, isDir: boolean): IStorageItem =>
	({ location, is_dir: isDir }) as IStorageItem;

test("only folders are offered, sorted by their display name", () => {
	const entries = subfolderEntries(
		[
			item("apps/a/upload/inbox/report.pdf", false),
			item("apps/a/upload/inbox/scans", true),
			item("apps/a/upload/inbox/%C3%9Cbersicht", true),
			item("apps/a/upload/inbox/archive", true),
		],
		"inbox",
	);
	expect(entries.map((entry) => entry.path)).toEqual([
		"inbox/archive",
		"inbox/scans",
		"inbox/%C3%9Cbersicht",
	]);
	expect(entries.map((entry) => entry.name)).toEqual([
		"archive",
		"scans",
		"Übersicht",
	]);
});

test("nothing is offered before the folders load", () => {
	expect(subfolderEntries(undefined, "")).toEqual([]);
});

test("the watched folder defaults to the top of the app storage", () => {
	expect(watchedFolder({})).toBe("");
	expect(watchedFolder({ folder: 3 })).toBe("");
	expect(watchedFolder({ folder: "/inbox/scans/" })).toBe("inbox/scans");
});
