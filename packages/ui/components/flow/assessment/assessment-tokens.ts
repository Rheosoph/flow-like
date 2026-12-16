import type {
	IAssessmentDimension,
	IAssessmentSeverity,
} from "../../../lib/board-assessment";
import type { IAssessmentBand } from "../../../lib/board-assessment-view";

/**
 * Every class string here is written out in full. Tailwind has no runtime JIT in
 * this app, so a class assembled from a template literal simply does not exist.
 */

export const BAND_SQUARE: Record<IAssessmentBand, string> = {
	risk: "bg-red-500",
	watch: "bg-amber-500",
	good: "bg-emerald-500",
	unassessed: "bg-muted-foreground/40",
};

export const BAND_TEXT: Record<IAssessmentBand, string> = {
	risk: "text-red-600 dark:text-red-400",
	watch: "text-amber-600 dark:text-amber-400",
	good: "text-emerald-600 dark:text-emerald-400",
	unassessed: "text-muted-foreground",
};

export const BAND_TINT: Record<IAssessmentBand, string> = {
	risk: "bg-red-500/10 dark:bg-red-500/15",
	watch: "bg-amber-500/10 dark:bg-amber-500/15",
	good: "bg-emerald-500/10 dark:bg-emerald-500/15",
	unassessed: "bg-muted/60",
};

export const SEVERITY_TEXT: Record<IAssessmentSeverity, string> = {
	blocking: "text-red-600 dark:text-red-400",
	high: "text-red-600 dark:text-red-400",
	medium: "text-amber-600 dark:text-amber-400",
	low: "text-sky-600 dark:text-sky-400",
};

export const DIMENSION_SHORT: Record<IAssessmentDimension, string> = {
	security: "SEC",
	privacy: "PRIV",
	governance: "GOV",
	reliability: "REL",
	performance: "PERF",
	cost: "COST",
};
