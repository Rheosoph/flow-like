import { describe, expect, test } from "bun:test";
import { i18n } from "@flow-like/locales";
import {
	ASSESSMENT_DIMENSIONS,
	ASSESSMENT_RULES,
	ASSESSMENT_SEVERITIES,
	type IAssessmentSource,
} from "../../../../lib/board-assessment";
import {
	type AdminTranslate,
	dimensionLabel,
	findingCopy,
	findingTitle,
	severityLabel,
	sourceLabel,
} from "./findings-copy";

const t = i18n.getFixedT("en", "admin") as AdminTranslate;

const PARAMS: Record<string, string> = {
	model: "openai/gpt-4o",
	class: "personal",
	via: "tools",
	count: "3",
	rate: "12.5",
	runs: "40",
	failures: "5",
	p95Ms: "41250",
};

describe("findingCopy", () => {
	test("every rule has its own title and a filled explanation", () => {
		const titles = new Set<string>();
		for (const rule of ASSESSMENT_RULES) {
			const copy = findingCopy(t, { rule, params: PARAMS });
			expect(copy.title.length).toBeGreaterThan(0);
			expect(copy.title).not.toContain("_");
			expect(copy.explanation.length).toBeGreaterThan(0);
			expect(copy.explanation).not.toContain("{{");
			expect(copy.explanation).not.toContain(rule);
			titles.add(copy.title);
		}
		expect(titles.size).toBe(ASSESSMENT_RULES.length);
	});

	test("explanations carry the finding's params", () => {
		expect(
			findingCopy(t, { rule: "data_to_unapproved_model", params: PARAMS })
				.explanation,
		).toBe("Personal data reaches openai/gpt-4o, which may not see it.");
		expect(
			findingCopy(t, { rule: "high_failure_rate", params: PARAMS }).explanation,
		).toBe("5 of 40 runs failed in the last 30 days (12.5%).");
		expect(
			findingCopy(t, { rule: "slow_interactive_runs", params: PARAMS })
				.explanation,
		).toContain("41.3 s");
		expect(
			findingCopy(t, { rule: "model_needs_review", params: PARAMS })
				.explanation,
		).toStartWith("openai/gpt-4o ");
	});

	test("variants follow the params", () => {
		const unreviewed = (model: string) =>
			findingCopy(t, {
				rule: "personal_data_to_unreviewed_model",
				params: { model },
			}).explanation;
		expect(unreviewed("mistral/large")).toContain("mistral/large");
		expect(unreviewed("dynamic")).toContain("picked while the board runs");

		const injection = (via: string) =>
			findingCopy(t, {
				rule: "prompt_injection_exfiltration",
				params: { via },
			}).explanation;
		expect(injection("tools")).toContain("its tools can send data out");
		expect(injection("output")).toContain("its answer is sent out");

		const unknown = (count: string) =>
			findingCopy(t, { rule: "unknown_effects", params: { count } })
				.explanation;
		expect(unknown("1")).toContain("this node does");
		expect(unknown("4")).toContain("these 4 nodes do");
	});

	test("a rule the client doesn't know yet still reads as text", () => {
		expect(findingTitle(t, "new_server_rule")).toBe("New server rule");
		expect(findingCopy(t, { rule: "new_server_rule" }).explanation).toBe("");
	});
});

describe("labels", () => {
	test("dimensions and severities are translated words", () => {
		for (const dimension of ASSESSMENT_DIMENSIONS) {
			const label = dimensionLabel(t, dimension);
			expect(label.charAt(0)).toBe(label.charAt(0).toUpperCase());
			expect(label).not.toBe(dimension);
		}
		expect(ASSESSMENT_SEVERITIES.map((s) => severityLabel(t, s))).toEqual([
			"Low",
			"Medium",
			"High",
			"Blocking",
		]);
	});

	test("sources name where the data came from", () => {
		const sources: IAssessmentSource[] = [
			{ kind: "table", name: "customers" },
			{ kind: "stored_data" },
			{ kind: "inbound" },
			{ kind: "untrusted" },
			{ kind: "secret", variable: "api_key" },
			{ kind: "model_output" },
		];
		expect(sources.map((source) => sourceLabel(t, source))).toEqual([
			"table “customers”",
			"stored data",
			"what people send in",
			"outside content",
			"secret “api_key”",
			"AI output",
		]);
	});
});
