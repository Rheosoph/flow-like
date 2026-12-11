import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CourseListItem, LearningPath } from "../../lib/learn/types";
import { LearningPathChooser } from "./learning-path-chooser";

vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({
		t: (_key: string, fallback: string, args: Record<string, unknown> = {}) =>
			fallback.replace(/\{\{(\w+)\}\}/g, (_match, key: string) =>
				String(args[key] ?? key),
			),
	}),
}));
const course = (id: string, minutes: number): CourseListItem => ({
	id,
	name: id,
	estimated_minutes: minutes,
	language: "en",
	slug: id,
	difficulty: "BEGINNER",
	category: "GENERAL",
	is_published: true,
	icon_url: null,
	banner_url: null,
	tags: [],
	position: 0,
	description: null,
});
const path = (
	id: string,
	title: string,
	position: number,
	courses: CourseListItem[],
	published = true,
): LearningPath => ({
	id,
	title,
	position,
	description:
		"Prerequisites: finish the foundation. Optional practice: inspect failures.",
	slug: id,
	is_published: published,
	steps: courses.map((c, i) => ({ course_id: c.id, position: i, course: c })),
});
const paths = [
	path("path-first-workflow", "First workflow", 0, [course("Welcome", 10)]),
	path("path-integrate-automate", "Automate work", 1, [
		course("Events", 20),
		course("APIs", 30),
	]),
	path("path-ai-assistant", "Build AI workflows", 2, [course("Models", 25)]),
	path("path-team-app", "Build and ship apps", 3, [course("Pages", 35)]),
	path("legacy", "Retired builders path", 0, [], false),
];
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
	vi.clearAllMocks();
});
const choice = (title: string) => {
	const button = [
		...container.querySelectorAll<HTMLButtonElement>("button[aria-expanded]"),
	].find((item) => item.textContent?.includes(title));
	if (!button) throw new Error(`Missing path: ${title}`);
	return button;
};

describe("learning path choices", () => {
	it("starts compact, excludes retired drafts, and expands only the chosen route", async () => {
		await act(async () =>
			root.render(
				<LearningPathChooser paths={paths} onSelectCourse={vi.fn()} />,
			),
		);
		expect(container.querySelectorAll("button[aria-expanded]")).toHaveLength(4);
		expect(container.textContent).not.toContain("Retired builders path");
		expect(container.querySelectorAll("article")).toHaveLength(0);
		await act(async () => choice("Automate work").click());
		expect(container.querySelectorAll("article")).toHaveLength(1);
		expect(container.querySelector("article")?.textContent).toContain("APIs");
		await act(async () => choice("Build AI workflows").click());
		expect(container.querySelectorAll("article")).toHaveLength(1);
		expect(container.querySelector("article")?.textContent).toContain("Models");
		expect(container.querySelector("article")?.textContent).not.toContain(
			"APIs",
		);
		await act(async () => choice("Build AI workflows").click());
		expect(container.querySelectorAll("article")).toHaveLength(0);
	});
	it("keeps later courses accessible and the complete prerequisite description available", async () => {
		const open = vi.fn();
		await act(async () =>
			root.render(<LearningPathChooser paths={paths} onSelectCourse={open} />),
		);
		await act(async () => choice("Automate work").click());
		const courseButtons =
			container.querySelectorAll<HTMLButtonElement>("article ol button");
		expect(courseButtons[1].disabled).toBe(false);
		await act(async () => courseButtons[1].click());
		expect(open).toHaveBeenCalledWith(paths[1].steps[1].course);
		expect(container.textContent).not.toContain("Locked");
		const details = container.querySelector("details");
		if (!details) throw new Error("Missing path description");
		await act(async () => details.querySelector("summary")?.click());
		expect(details.open).toBe(true);
		expect(details.textContent).toContain(paths[1].description);
	});
	it("excludes completed course time and hides a selected path when it is unpublished", async () => {
		await act(async () =>
			root.render(
				<LearningPathChooser
					paths={paths}
					progressByCourseId={{ Events: 1 }}
				/>,
			),
		);
		expect(choice("Automate work").textContent).toContain("30 min remaining");
		await act(async () => choice("Automate work").click());
		await act(async () =>
			root.render(
				<LearningPathChooser
					paths={paths.map((p) =>
						p.id === "path-integrate-automate"
							? { ...p, is_published: false }
							: p,
					)}
				/>,
			),
		);
		expect(container.querySelectorAll("article")).toHaveLength(0);
		expect(container.textContent).not.toContain("Automate work");
	});
});
