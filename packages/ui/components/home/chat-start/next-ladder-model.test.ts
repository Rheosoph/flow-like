import { describe, expect, test } from "bun:test";
import type { IGuideRun } from "../../../lib/guide/guide-model";
import { GUIDE_TOURS } from "../../../lib/guide/guide-tours";
import { ladderSteps, ladderTour, ladderTry } from "./next-ladder-model";
const ladderRungs = (...args: Parameters<typeof ladderSteps>) =>
	ladderSteps(...args).map(({ rung }) => rung);

const USE = GUIDE_TOURS.use;
const BUILD = GUIDE_TOURS.build;
const run = (
	tour: IGuideRun["tour"],
	step: number,
	flags: string[] = [],
): IGuideRun => ({ tour, step, flags });
const step = (tour: typeof USE, id: string) => {
	const found = tour.steps.find((candidate) => candidate.id === id);
	if (!found) throw new Error(`no step ${id} in tour ${tour.id}`);
	return found;
};

describe("which tour the ladder shows", () => {
	test("the running tour, whatever is done", () => {
		expect(
			ladderTour({ run: run("build", 2), completed: ["build"], role: "use" }),
		).toBe("build");
	});

	test("the welcome answer first, then the other tour", () => {
		expect(ladderTour({ run: null, completed: [], role: "build" })).toBe(
			"build",
		);
		expect(ladderTour({ run: null, completed: ["build"], role: "build" })).toBe(
			"use",
		);
		expect(ladderTour({ run: null, completed: [], role: null })).toBe("use");
	});

	test("nothing once every tour is done", () => {
		expect(
			ladderTour({ run: null, completed: ["use", "build"], role: null }),
		).toBeNull();
	});
});

describe("the ladder's rungs", () => {
	test("one per step the person sees, without the approval nobody asked for", () => {
		const rungs = ladderRungs(USE, null);
		expect(rungs).toHaveLength(USE.steps.length - 1);
		expect(new Set(rungs)).toEqual(new Set(["todo"]));
	});

	test("filled up to the running step", () => {
		expect(ladderRungs(USE, run("use", 2)).slice(0, 4)).toEqual([
			"done",
			"done",
			"current",
			"todo",
		]);
	});

	test("the approval step counts once its flag came up", () => {
		expect(
			ladderRungs(USE, run("use", 4, ["approval"])).filter(
				(rung) => rung === "done",
			),
		).toHaveLength(4);
		expect(ladderRungs(USE, run("use", 4, ["approval"]))).toHaveLength(
			USE.steps.length,
		);
	});

	test("each rung keeps its step, in the tour's order", () => {
		const steps = ladderSteps(USE, run("use", 1));
		expect(steps.map(({ step }) => step.id)).toEqual(
			USE.steps.filter((entry) => !entry.requires).map((entry) => entry.id),
		);
		expect(steps[1]?.rung).toBe("current");
	});

	test("another tour's run fills nothing", () => {
		expect(ladderRungs(BUILD, run("use", 3))).not.toContain("done");
	});
});

describe("what Try does", () => {
	test("goes to the step's page from elsewhere", () => {
		expect(ladderTry(step(USE, "details"), "/")).toEqual({
			kind: "go",
			href: "/chat",
		});
	});

	test("clicks the control, with the page it leads to as the way there", () => {
		expect(ladderTry(step(USE, "switcher"), "/")).toEqual({
			kind: "click",
			target: "bot-switcher",
			href: "/",
		});
	});

	test("moves on for a step that only asks to watch", () => {
		expect(ladderTry(step(USE, "watch"), "/chat")).toEqual({ kind: "next" });
	});

	test("puts the focus where the person types on the step's page", () => {
		expect(ladderTry(step(USE, "send"), "/chat")).toEqual({
			kind: "focus",
			target: "chat-composer",
		});
	});

	test("has nothing for a step only the person can finish", () => {
		expect(ladderTry(step(BUILD, "wait"), "/")).toBeNull();
	});
});
