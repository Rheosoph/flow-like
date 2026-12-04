import { describe, expect, it, vi } from "vitest";
import { resolveLessonApp } from "./lesson-app-resolution";
import { type UserCourseEnrollment, translateId } from "./types";

const enrollment: UserCourseEnrollment = {
	id: "enrollment",
	user_id: "learner",
	course_id: "course",
	started_at: "2026-01-01",
	last_seen_at: "2026-01-01",
	completed_at: null,
	linked_app_ids: { practice: "learner-copy" },
	id_maps: {
		practice: {
			source_app_id: "template",
			app_id: "learner-copy",
			boards: { "source-board": "copy-board" },
			nodes: { "source-node": "copy-node" },
			pins: {},
			events: {},
			pages: {},
			layers: {},
		},
	},
};

describe("lesson app resolution", () => {
	it("waits for the new fork mapping before opening a source board or node", async () => {
		const order: string[] = [];
		const resolved = await resolveLessonApp({
			appId: "template",
			alias: "practice",
			openApp: async () => {
				order.push("open");
				return { app_id: "learner-copy" };
			},
			refreshEnrollment: async () => {
				order.push("refresh");
				return enrollment;
			},
		});
		expect(order).toEqual(["open", "refresh"]);
		expect(resolved?.appId).toBe("learner-copy");
		expect(
			translateId(
				resolved?.enrollment,
				resolved?.alias,
				"boards",
				"source-board",
			),
		).toBe("copy-board");
		expect(
			translateId(
				resolved?.enrollment,
				resolved?.alias,
				"nodes",
				"source-node",
			),
		).toBe("copy-node");
	});
	it("reuses an existing copy without opening or refreshing it", async () => {
		const openApp = vi.fn();
		const refreshEnrollment = vi.fn();
		const resolved = await resolveLessonApp({
			appId: "template",
			alias: "practice",
			enrollment,
			openApp,
			refreshEnrollment,
		});
		expect(resolved?.appId).toBe("learner-copy");
		expect(openApp).not.toHaveBeenCalled();
		expect(refreshEnrollment).not.toHaveBeenCalled();
	});
	it("does not navigate with stale source IDs when the new mapping cannot be read", async () => {
		await expect(
			resolveLessonApp({
				alias: "practice",
				openApp: async () => ({ app_id: "learner-copy" }),
				refreshEnrollment: async () => undefined,
			}),
		).rejects.toThrow("not ready");
	});
	it("resolves the alias of a direct link to an existing learner copy", async () => {
		const resolved = await resolveLessonApp({
			appId: "learner-copy",
			enrollment,
			openApp: vi.fn(),
			refreshEnrollment: vi.fn(),
		});
		expect(resolved?.alias).toBe("practice");
	});
});
