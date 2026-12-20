import {
	type GuideTourId,
	type IGuideRun,
	type IGuideStep,
	type IGuideTour,
	routeMatches,
} from "../../../lib/guide/guide-model";
import { guideStepHref } from "../../../lib/guide/guide-tours";

const TOUR_ORDER: readonly GuideTourId[] = ["use", "build"];

export interface LadderGuideState {
	readonly run: IGuideRun | null;
	readonly completed: readonly GuideTourId[];
	/** The welcome question's answer, offered first. */
	readonly role: GuideTourId | null;
}

/** The tour the ladder shows: the running one, else the first one not done yet. */
export function ladderTour(state: LadderGuideState): GuideTourId | null {
	if (state.run) return state.run.tour;
	const order = state.role
		? [state.role, ...TOUR_ORDER.filter((tour) => tour !== state.role)]
		: TOUR_ORDER;
	return order.find((tour) => !state.completed.includes(tour)) ?? null;
}

export type LadderRung = "done" | "current" | "todo";

export interface LadderStep {
	readonly step: IGuideStep;
	readonly rung: LadderRung;
}

/** The steps the person will see, done up to the running step. */
export function ladderSteps(
	tour: IGuideTour,
	run: IGuideRun | null,
): LadderStep[] {
	const at = run?.tour === tour.id ? run.step : -1;
	return tour.steps.flatMap((step, index): LadderStep[] => {
		if (step.requires && !run?.flags.includes(step.requires)) return [];
		if (index < at) return [{ step, rung: "done" }];
		return [{ step, rung: index === at ? "current" : "todo" }];
	});
}

export type LadderTry =
	| { readonly kind: "go"; readonly href: string }
	| { readonly kind: "click"; readonly target: string; readonly href?: string }
	| { readonly kind: "focus"; readonly target: string }
	| { readonly kind: "next" };

/** The page a step is done on when it has no page of its own, such as "open Explore". */
function completionHref(step: IGuideStep): string | undefined {
	for (const trigger of step.completeOn) {
		const href = "route" in trigger ? guideStepHref(trigger.route) : undefined;
		if (href) return href;
	}
	return undefined;
}

/**
 * What "Try" does for the running step: go to the step's page, click its control for the person,
 * move on, or put the focus where they act. `null` when only the person can do it.
 */
export function ladderTry(
	step: IGuideStep,
	pathname: string,
): LadderTry | null {
	const href = guideStepHref(step.route) ?? completionHref(step);
	if (step.route && !routeMatches(pathname, step.route) && href) {
		return { kind: "go", href };
	}
	if (step.act === "next") return { kind: "next" };
	if (step.act === "click" && step.target) {
		return { kind: "click", target: step.target, href };
	}
	if (step.target) return { kind: "focus", target: step.target };
	return href ? { kind: "go", href } : null;
}
