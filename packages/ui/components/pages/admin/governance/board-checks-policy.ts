import type {
	IAssessmentPolicy,
	IAssessmentRuleOverride,
	IAssessmentSeverity,
} from "../../../../lib/board-assessment";

/** How the platform runs one check: as built, switched off, or at another severity. */
export type RuleSetting = "default" | "off" | IAssessmentSeverity;

export function ruleSetting(
	override: IAssessmentRuleOverride | undefined,
): RuleSetting {
	if (!override) return "default";
	if (!override.enabled) return "off";
	return override.severity ?? "default";
}

export function withRuleSetting(
	rules: IAssessmentPolicy["rules"],
	id: string,
	setting: RuleSetting,
): IAssessmentPolicy["rules"] {
	const { [id]: _previous, ...rest } = rules;
	if (setting === "default") return rest;
	if (setting === "off") return { ...rest, [id]: { enabled: false } };
	return { ...rest, [id]: { enabled: true, severity: setting } };
}

/** The run thresholds as typed: failure rates in percent, the wait time in seconds. */
export interface ThresholdDraft {
	minRuns: string;
	failureRateMedium: string;
	failureRateHigh: string;
	interactiveP95: string;
}

export type ThresholdProblem = keyof ThresholdDraft;

export function thresholdDraft(policy: IAssessmentPolicy): ThresholdDraft {
	return {
		minRuns: String(policy.minRuns),
		failureRateMedium: String(
			Math.round(policy.failureRateMedium * 10_000) / 100,
		),
		failureRateHigh: String(Math.round(policy.failureRateHigh * 10_000) / 100),
		interactiveP95: String(Math.round(policy.interactiveP95Ms / 100) / 10),
	};
}

function number(value: string) {
	const trimmed = value.trim().replace(",", ".");
	return trimmed === "" ? Number.NaN : Number(trimmed);
}

/** Validates the draft and folds it into the policy; `policy` is absent while a field is wrong. */
export function applyThresholds(
	policy: IAssessmentPolicy,
	draft: ThresholdDraft,
): { policy?: IAssessmentPolicy; problems: ThresholdProblem[] } {
	const minRuns = number(draft.minRuns);
	const medium = number(draft.failureRateMedium);
	const high = number(draft.failureRateHigh);
	const seconds = number(draft.interactiveP95);
	const percent = (value: number) => value > 0 && value <= 100;
	const problems: ThresholdProblem[] = [];
	if (!Number.isInteger(minRuns) || minRuns < 1) problems.push("minRuns");
	if (!percent(medium)) problems.push("failureRateMedium");
	if (!percent(high) || (percent(medium) && high < medium))
		problems.push("failureRateHigh");
	if (!(seconds > 0)) problems.push("interactiveP95");
	if (problems.length > 0) return { problems };
	return {
		problems,
		policy: {
			...policy,
			minRuns,
			failureRateMedium: medium / 100,
			failureRateHigh: high / 100,
			interactiveP95Ms: Math.round(seconds * 1000),
		},
	};
}
