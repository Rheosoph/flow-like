import { describe, expect, it } from "bun:test";
import {
	applyShortcutRequest,
	parseShortcutRequest,
} from "../local-mcp-ui/shortcut-args";

const context = {
	profileId: "p1",
	newId: () => "new",
	now: () => "2026-01-01T00:00:00.000Z",
};

function change(args: Record<string, unknown>) {
	const request = parseShortcutRequest(args);
	if (request.action === "list") throw new Error("expected a change");
	return request;
}

const base = (id: string, order: number) => ({
	id,
	profileId: "p1",
	label: id,
	path: `/${id}`,
	order,
	createdAt: "2025-01-01T00:00:00.000Z",
});

describe("shortcut MCP arguments", () => {
	it("accepts only in-app paths", () => {
		expect(
			parseShortcutRequest({ action: "add", label: "A", path: "/library" }),
		).toMatchObject({ path: "/library" });
		for (const path of ["https://x.test", "//x.test", "library", "/a\\b"])
			expect(() =>
				parseShortcutRequest({ action: "add", label: "A", path }),
			).toThrow("path");
	});

	it("bounds labels and requires fields", () => {
		expect(() =>
			parseShortcutRequest({ action: "add", label: "", path: "/a" }),
		).toThrow("label");
		expect(() =>
			parseShortcutRequest({
				action: "add",
				label: "x".repeat(101),
				path: "/a",
			}),
		).toThrow("label");
		expect(() => parseShortcutRequest({ action: "add", label: "A" })).toThrow(
			"path",
		);
		expect(() =>
			parseShortcutRequest({ action: "update", shortcut_id: "a" }),
		).toThrow("Nothing to update");
		expect(() => parseShortcutRequest({ action: "nope" })).toThrow("action");
	});

	it("appends, updates, removes and reorders", () => {
		const current = [base("a", 0), base("b", 1)];
		const added = applyShortcutRequest(
			current,
			change({ action: "add", label: "C", path: "/c" }),
			context,
		);
		expect(added.map((s) => [s.id, s.order])).toEqual([
			["a", 0],
			["b", 1],
			["new", 2],
		]);
		const updated = applyShortcutRequest(
			current,
			change({
				action: "update",
				shortcut_id: "a",
				label: "Z",
				icon: null,
			}),
			context,
		);
		expect(updated[0]).toMatchObject({ label: "Z", path: "/a" });
		const removed = applyShortcutRequest(
			current,
			{ action: "remove", shortcutId: "a" },
			context,
		);
		expect(removed.map((s) => [s.id, s.order])).toEqual([["b", 0]]);
		const reordered = applyShortcutRequest(
			current,
			change({ action: "reorder", shortcut_ids: ["b", "a"] }),
			context,
		);
		expect(reordered.map((s) => s.id)).toEqual(["b", "a"]);
		expect(() =>
			applyShortcutRequest(
				current,
				{ action: "reorder", order: ["a"] },
				context,
			),
		).toThrow("every existing");
		expect(() =>
			applyShortcutRequest(
				current,
				{ action: "remove", shortcutId: "q" },
				context,
			),
		).toThrow("No shortcut");
	});
});
