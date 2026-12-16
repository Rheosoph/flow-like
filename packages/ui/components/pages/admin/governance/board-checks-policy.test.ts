import { describe, expect, test } from "bun:test";
import type { IAssessmentPolicy } from "../../../../lib/board-assessment";
import {
	applyThresholds,
	ruleSetting,
	thresholdDraft,
	withRuleSetting,
} from "./board-checks-policy";

const policy: IAssessmentPolicy = {
	rules: { dynamic_model: { enabled: false } },
	minRuns: 20,
	failureRateMedium: 0.05,
	failureRateHigh: 0.2,
	interactiveP95Ms: 30_000,
};

describe("rule settings", () => {
	test("read from the override", () => {
		expect(ruleSetting(undefined)).toBe("default");
		expect(ruleSetting({ enabled: false, severity: "high" })).toBe("off");
		expect(ruleSetting({ enabled: true, severity: "low" })).toBe("low");
		expect(ruleSetting({ enabled: true })).toBe("default");
	});

	test("default removes the override, others replace it", () => {
		expect(withRuleSetting(policy.rules, "dynamic_model", "default")).toEqual(
			{},
		);
		expect(withRuleSetting(policy.rules, "model_call_in_loop", "low")).toEqual({
			dynamic_model: { enabled: false },
			model_call_in_loop: { enabled: true, severity: "low" },
		});
		expect(withRuleSetting({}, "unknown_effects", "off")).toEqual({
			unknown_effects: { enabled: false },
		});
	});
});

describe("thresholds", () => {
	test("show rates in percent and the wait in seconds", () => {
		expect(thresholdDraft({ ...policy, failureRateMedium: 0.07 })).toEqual({
			minRuns: "20",
			failureRateMedium: "7",
			failureRateHigh: "20",
			interactiveP95: "30",
		});
	});

	test("round-trip into the policy", () => {
		const result = applyThresholds(policy, {
			minRuns: "50",
			failureRateMedium: "2,5",
			failureRateHigh: "15",
			interactiveP95: "12.5",
		});
		expect(result.problems).toEqual([]);
		expect(result.policy).toEqual({
			rules: policy.rules,
			minRuns: 50,
			failureRateMedium: 0.025,
			failureRateHigh: 0.15,
			interactiveP95Ms: 12_500,
		});
	});

	test("reject values the rules can't use", () => {
		const result = applyThresholds(policy, {
			minRuns: "2.5",
			failureRateMedium: "0",
			failureRateHigh: "120",
			interactiveP95: "",
		});
		expect(result.policy).toBeUndefined();
		expect(result.problems).toEqual([
			"minRuns",
			"failureRateMedium",
			"failureRateHigh",
			"interactiveP95",
		]);
		expect(
			applyThresholds(policy, {
				...thresholdDraft(policy),
				failureRateMedium: "30",
				failureRateHigh: "20",
			}).problems,
		).toEqual(["failureRateHigh"]);
	});
});
