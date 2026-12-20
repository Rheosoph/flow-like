import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { IStorageItem } from "../../lib/schema/storage/storage-item";
import { StorageFolderBar } from "./storage-breadcrumbs";
import { storageKind } from "./storage-kind";
import { StorageListing } from "./storage-list";

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

const file = (location: string, day: number): IStorageItem => ({
	location,
	is_dir: false,
	size: 1024,
	last_modified: new Date(Date.UTC(2026, 10, day)).toISOString(),
});

const folder = (location: string): IStorageItem => ({
	location,
	is_dir: true,
	size: 0,
	last_modified: "",
});

async function renderListing(items: IStorageItem[], showRecent: boolean) {
	await act(async () => {
		root.render(
			<StorageListing
				items={items}
				showRecent={showRecent}
				viewMode="list"
				query=""
				renderItem={(item, variant) => (
					<div data-item={item.location} data-variant={variant} />
				)}
			/>,
		);
	});
	return [...container.querySelectorAll("section")].map((section) => ({
		title: section.querySelector("h3")?.textContent,
		items: [...section.querySelectorAll("[data-item]")].map((node) =>
			node.getAttribute("data-item"),
		),
	}));
}

describe("StorageFolderBar", () => {
	it("shows nothing at the top level", async () => {
		await act(async () => {
			root.render(
				<StorageFolderBar prefix="" rootLabel="Files" onNavigate={vi.fn()} />,
			);
		});
		expect(container.innerHTML).toBe("");
	});

	it.each([
		["Reports", "Files", ""],
		["Reports/Q1%20draft", "Reports", "Reports"],
	])("goes up one level from %s", async (prefix, backLabel, parentPrefix) => {
		const onNavigate = vi.fn();
		await act(async () => {
			root.render(
				<StorageFolderBar
					prefix={prefix}
					rootLabel="Files"
					onNavigate={onNavigate}
				/>,
			);
		});
		const [back, path] = container.querySelectorAll("button");
		expect(back?.textContent).toBe(backLabel);
		expect(path?.textContent).toBe(
			decodeURIComponent(prefix.split("/").pop() ?? ""),
		);
		await act(async () => back?.click());
		expect(onNavigate).toHaveBeenCalledWith(parentPrefix);
	});
});

describe("StorageListing", () => {
	const folders = [folder("docs"), folder("media")];
	const files = Array.from({ length: 7 }, (_, index) =>
		file(`file-${index}.txt`, index + 1),
	);

	it("puts the three newest files under Recent once more than six are listed", async () => {
		const groups = await renderListing([...folders, ...files], true);
		expect(groups.map((group) => group.title)).toEqual([
			"Recent",
			"Folders",
			"Files",
		]);
		expect(groups[0]?.items).toEqual([
			"file-6.txt",
			"file-5.txt",
			"file-4.txt",
		]);
		expect(groups[1]?.items).toEqual(["docs", "media"]);
		expect(groups[2]?.items).toHaveLength(7);
	});

	it.each([
		["six files", files.slice(0, 6), true],
		["a search or a subfolder", files, false],
	])("leaves Recent out for %s", async (_label, listed, showRecent) => {
		const groups = await renderListing(listed, showRecent);
		expect(groups.map((group) => group.title)).toEqual(["Files"]);
	});
});

describe("storageKind", () => {
	it.each([
		["Report.PDF", false, "pdf"],
		["budget.xlsx", false, "sheet"],
		["photo.heic", false, "image"],
		["notes", false, "file"],
		["archive.tar.gz", false, "archive"],
		["docs", true, "folder"],
	])("sorts %s into its kind", (name, isDir, kind) => {
		expect(storageKind(name, isDir)).toBe(kind);
	});
});
