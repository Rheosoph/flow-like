import { describe, expect, test } from "bun:test";
import type { IAssessmentFinding, IBoardAssessment } from "./board-assessment";
import {
	type AssessmentTranslate,
	acceptedCount,
	describeSource,
	dimensionGrade,
	explainFinding,
	findingNodeIds,
	gradeBand,
	profileFlags,
	ruleTitle,
	weakestDimension,
} from "./board-assessment-view";

type Options = Record<string, unknown> & { count?: number };

function fill(text: string, options: Options): string {
	return Object.entries(options).reduce(
		(result, [name, value]) => result.replaceAll(`{{${name}}}`, String(value)),
		text,
	);
}

const t = ((_key: string, second?: string | Options, third?: Options) => {
	if (typeof second === "string") return fill(second, third ?? {});
	const options = second ?? {};
	const plural =
		options.count === 1 ? options.defaultValue_one : options.defaultValue_other;
	return fill(String(plural ?? ""), options);
}) as unknown as AssessmentTranslate;

function finding(overrides: Partial<IAssessmentFinding>): IAssessmentFinding {
	return {
		rule: "personal_data_egress",
		dimension: "privacy",
		severity: "high",
		fingerprint: "fp",
		...overrides,
	};
}

function assessment(
	overrides: Partial<IBoardAssessment> = {},
): IBoardAssessment {
	return {
		grade: "A",
		grades: {
			security: "A",
			privacy: "A",
			governance: "A",
			reliability: "A",
			performance: "A",
			cost: "A",
		},
		findings: [],
		counts: { blocking: 0, high: 0, medium: 0, low: 0, accepted: 0 },
		profile: {
			usesAi: false,
			externalModels: false,
			personalData: false,
			untrustedInput: false,
			actsAutonomously: false,
			effects: [],
		},
		knownNodes: 0,
		nodeCount: 0,
		...overrides,
	};
}

describe("grades", () => {
	test("A and B are good, C is watch, D and F are risk, none is unassessed", () => {
		expect(gradeBand("A")).toBe("good");
		expect(gradeBand("B")).toBe("good");
		expect(gradeBand("C")).toBe("watch");
		expect(gradeBand("D")).toBe("risk");
		expect(gradeBand("F")).toBe("risk");
		expect(gradeBand(undefined)).toBe("unassessed");
	});

	test("the weakest dimension is the worst grade, the first one on a tie", () => {
		const base = assessment();
		expect(weakestDimension(base)).toBeUndefined();
		expect(weakestDimension(undefined)).toBeUndefined();
		expect(
			weakestDimension({
				...base,
				grades: { ...base.grades, cost: "C", privacy: "C", security: "B" },
			}),
		).toBe("privacy");
		expect(
			weakestDimension({
				...base,
				grades: { ...base.grades, cost: "F", privacy: "C" },
			}),
		).toBe("cost");
	});

	test("a dimension the server leaves out reads as A on an assessed board only", () => {
		const partial = {
			...assessment(),
			grades: { privacy: "D" },
		} as unknown as IBoardAssessment;
		expect(dimensionGrade(partial, "cost")).toBe("A");
		expect(dimensionGrade(partial, "privacy")).toBe("D");
		expect(dimensionGrade(undefined, "cost")).toBeUndefined();
	});

	test("accepted findings come from the server's counts, else from the list", () => {
		expect(
			acceptedCount(
				assessment({
					counts: { blocking: 0, high: 0, medium: 0, low: 0, accepted: 3 },
				}),
			),
		).toBe(3);
		expect(
			acceptedCount({
				...assessment({
					findings: [finding({ accepted: "false_positive" }), finding({})],
				}),
				counts: undefined,
			} as unknown as IBoardAssessment),
		).toBe(1);
		expect(acceptedCount(undefined)).toBe(0);
	});
});

describe("profile and nodes", () => {
	test("profile flags list only what is true, in a fixed order", () => {
		const profile = {
			...assessment().profile,
			actsAutonomously: true,
			usesAi: true,
		};
		expect(profileFlags(profile)).toEqual(["usesAi", "actsAutonomously"]);
		expect(profileFlags(undefined)).toEqual([]);
	});

	test("a finding names its own node first and each source node once", () => {
		expect(
			findingNodeIds(
				finding({
					node: { nodeId: "sink", nodeName: "send", friendlyName: "Send" },
					sources: [
						{ nodeId: "reader", source: { kind: "stored_data" } },
						{ nodeId: "reader", source: { kind: "inbound" } },
						{ nodeId: "sink", source: { kind: "untrusted" } },
					],
				}),
			),
		).toEqual(["sink", "reader"]);
	});
});

describe("explanations", () => {
	test("a model finding names the model and the data class", () => {
		expect(
			explainFinding(
				finding({
					rule: "data_to_unapproved_model",
					params: { model: "openai/gpt-5", class: "sensitive" },
				}),
				t,
			),
		).toBe(
			"This node sends sensitive data to openai/gpt-5, which is not approved for it.",
		);
	});

	test("a model chosen at run time is explained without a model name", () => {
		expect(
			explainFinding(
				finding({
					rule: "personal_data_to_unreviewed_model",
					params: { model: "dynamic" },
				}),
				t,
			),
		).toStartWith("Personal data reaches a model chosen at run time");
	});

	test("prompt injection says whether the answer or the tools send data out", () => {
		const rule = "prompt_injection_exfiltration";
		expect(
			explainFinding(finding({ rule, params: { via: "output" } }), t),
		).toContain("its answer is sent out");
		expect(
			explainFinding(finding({ rule, params: { via: "tools" } }), t),
		).toContain("its tools can send data out");
	});

	test("credential exposure names the secret variables once", () => {
		expect(
			explainFinding(
				finding({
					rule: "credential_exposure",
					sources: [
						{ nodeId: "a", source: { kind: "secret", variable: "API_KEY" } },
						{ nodeId: "b", source: { kind: "secret", variable: "API_KEY" } },
					],
				}),
				t,
			),
		).toStartWith("The secret API_KEY reaches this node");
	});

	test("run statistics are filled from params", () => {
		expect(
			explainFinding(
				finding({
					rule: "high_failure_rate",
					params: { failures: "12", runs: "40", rate: "30.0" },
				}),
				t,
			),
		).toBe("12 of 40 runs failed in the last 30 days (30.0 %).");
		expect(
			explainFinding(
				finding({ rule: "slow_interactive_runs", params: { p95Ms: "12500" } }),
				t,
			),
		).toContain("longer than 12.5 s");
		expect(
			explainFinding(
				finding({ rule: "slow_interactive_runs", params: { p95Ms: "640" } }),
				t,
			),
		).toContain("longer than 640 ms");
	});

	test("undeclared effects are plural on the node type count", () => {
		const rule = "unknown_effects";
		expect(explainFinding(finding({ rule }), t)).toBe(
			"This node does not declare what it does, so it cannot be checked.",
		);
		expect(explainFinding(finding({ rule, params: { count: "4" } }), t)).toBe(
			"4 nodes of this type do not declare what they do, so they cannot be checked.",
		);
	});

	test("a rule this client does not know keeps a readable title and no explanation", () => {
		const unknown = finding({ rule: "future_rule_name" });
		expect(ruleTitle(unknown.rule, t)).toBe("Future rule name");
		expect(explainFinding(unknown, t)).toBe("");
	});

	test("sources read as plain words", () => {
		expect(describeSource({ kind: "table", name: "customers" }, t)).toBe(
			"Table customers",
		);
		expect(describeSource({ kind: "secret", variable: "TOKEN" }, t)).toBe(
			"Secret TOKEN",
		);
		expect(describeSource({ kind: "brand_new" } as unknown as never, t)).toBe(
			"Data source",
		);
	});
});
