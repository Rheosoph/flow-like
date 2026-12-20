import type { TFunction } from "i18next";
import {
	ASSESSMENT_DIMENSIONS,
	type IAssessmentDimension,
	type IAssessmentFinding,
	type IAssessmentGrade,
	type IAssessmentProfile,
	type IAssessmentSeverity,
	type IAssessmentSource,
	type IBoardAssessment,
	type INodeEffect,
	gradeRank,
} from "./board-assessment";

/** How the editor and the overview read the assessment contract. Keeps wording in one place. */

export type IAssessmentBand = "risk" | "watch" | "good" | "unassessed";

/** A/B good, C watch, D/F risk. A board without an assessment is never shown as good. */
export function gradeBand(
	grade: IAssessmentGrade | undefined,
): IAssessmentBand {
	switch (grade) {
		case "A":
		case "B":
			return "good";
		case "C":
			return "watch";
		case "D":
		case "F":
			return "risk";
		default:
			return "unassessed";
	}
}

export function dimensionGrade(
	assessment: IBoardAssessment | undefined,
	dimension: IAssessmentDimension,
): IAssessmentGrade | undefined {
	if (!assessment) return undefined;
	return assessment.grades?.[dimension] ?? "A";
}

/** The worst-graded dimension, the first in dimension order on a tie. `undefined` when all are A. */
export function weakestDimension(
	assessment: IBoardAssessment | undefined,
): IAssessmentDimension | undefined {
	let weakest: IAssessmentDimension | undefined;
	let weakestRank = 0;
	for (const dimension of ASSESSMENT_DIMENSIONS) {
		const grade = dimensionGrade(assessment, dimension);
		if (!grade) return undefined;
		const rank = gradeRank(grade);
		if (rank > weakestRank) {
			weakest = dimension;
			weakestRank = rank;
		}
	}
	return weakest;
}

export function acceptedCount(
	assessment: IBoardAssessment | undefined,
): number {
	return (
		assessment?.counts?.accepted ??
		assessment?.findings.filter((finding) => finding.accepted).length ??
		0
	);
}

export const PROFILE_FLAGS = [
	"usesAi",
	"externalModels",
	"personalData",
	"untrustedInput",
	"actsAutonomously",
] as const;
export type IProfileFlag = (typeof PROFILE_FLAGS)[number];

/** Descriptive only: what the board is, never how good it is. */
export function profileFlags(
	profile: IAssessmentProfile | undefined,
): IProfileFlag[] {
	return profile ? PROFILE_FLAGS.filter((flag) => profile[flag]) : [];
}

/** Every node a finding names, the node it sits on first. Deduped. */
export function findingNodeIds(finding: IAssessmentFinding): string[] {
	const ids = new Set<string>();
	if (finding.node) ids.add(finding.node.nodeId);
	for (const source of finding.sources ?? []) ids.add(source.nodeId);
	return [...ids];
}

/** The `flow`-namespaced `t` from `useTranslation("flow")`. */
export type AssessmentTranslate = TFunction<"flow">;

export function dimensionLabel(
	dimension: IAssessmentDimension,
	t: AssessmentTranslate,
): string {
	switch (dimension) {
		case "security":
			return t("security", "Security");
		case "privacy":
			return t("privacy", "Privacy");
		case "governance":
			return t("governance", "Governance");
		case "reliability":
			return t("reliability", "Reliability");
		case "performance":
			return t("performance", "Performance");
		case "cost":
			return t("cost", "Cost");
	}
}

export function severityLabel(
	severity: IAssessmentSeverity,
	t: AssessmentTranslate,
): string {
	switch (severity) {
		case "blocking":
			return t("assessmentSeverityBlocking", "Blocking");
		case "high":
			return t("assessmentSeverityHigh", "High");
		case "medium":
			return t("assessmentSeverityMedium", "Medium");
		case "low":
			return t("assessmentSeverityLow", "Low");
	}
}

export function bandLabel(
	band: IAssessmentBand,
	t: AssessmentTranslate,
): string {
	switch (band) {
		case "risk":
			return t("assessmentBandRisk", "At risk");
		case "watch":
			return t("watch", "Watch");
		case "good":
			return t("good", "Good");
		case "unassessed":
			return t("assessmentBandUnassessed", "Not assessed");
	}
}

export function bandDescription(
	band: IAssessmentBand,
	t: AssessmentTranslate,
): string {
	switch (band) {
		case "risk":
			return t(
				"assessmentBandRiskDescription",
				"A high or blocking finding is open",
			);
		case "watch":
			return t("assessmentBandWatchDescription", "A medium finding is open");
		case "good":
			return t("assessmentBandGoodDescription", "No open finding above low");
		case "unassessed":
			return t(
				"assessmentBandUnassessedDescription",
				"No assessment is available yet",
			);
	}
}

export function profileFlagLabel(
	flag: IProfileFlag,
	t: AssessmentTranslate,
): string {
	switch (flag) {
		case "usesAi":
			return t("assessmentProfileUsesAi", "Uses AI");
		case "externalModels":
			return t("assessmentProfileExternalModels", "External models");
		case "personalData":
			return t("assessmentProfilePersonalData", "Personal data");
		case "untrustedInput":
			return t("assessmentProfileUntrustedInput", "Untrusted input");
		case "actsAutonomously":
			return t("assessmentProfileActsAutonomously", "Acts autonomously");
	}
}

export function effectLabel(
	effect: INodeEffect,
	t: AssessmentTranslate,
): string {
	switch (effect) {
		case "model_call":
			return t("effectModelCall", "AI model");
		case "network_egress":
			return t("effectNetworkEgress", "Sends data out");
		case "sends_message":
			return t("effectSendsMessage", "Sends messages");
		case "untrusted_input":
			return t("effectUntrustedInput", "Untrusted input");
		case "reads_data":
			return t("effectReadsData", "Reads data");
		case "writes_data":
			return t("effectWritesData", "Writes data");
		case "executes_code":
			return t("effectExecutesCode", "Runs code");
		case "controls_system":
			return t("effectControlsSystem", "Controls the system");
		case "uses_credentials":
			return t("effectUsesCredentials", "Uses credentials");
		case "external_tools":
			return t("effectExternalTools", "External tools");
		case "masks_personal_data":
			return t("effectMasksPersonalData", "Masks personal data");
		case "human_approval":
			return t("effectHumanApproval", "Human approval");
	}
}

function dataClassLabel(value: string | undefined, t: AssessmentTranslate) {
	switch (value) {
		case "public":
			return t("assessmentClassPublic", "public");
		case "internal":
			return t("assessmentClassInternal", "internal");
		case "personal":
			return t("assessmentClassPersonal", "personal");
		case "sensitive":
			return t("assessmentClassSensitive", "sensitive");
		default:
			return value ?? t("assessmentClassPersonal", "personal");
	}
}

export function describeSource(
	source: IAssessmentSource,
	t: AssessmentTranslate,
): string {
	switch (source.kind) {
		case "table":
			return t("assessmentSourceTable", "Table {{name}}", {
				name: source.name,
			});
		case "stored_data":
			return t("assessmentSourceStoredData", "Stored data");
		case "inbound":
			return t("assessmentSourceInbound", "Inbound message");
		case "untrusted":
			return t("assessmentSourceUntrusted", "Untrusted content");
		case "secret":
			return t("assessmentSourceSecret", "Secret {{variable}}", {
				variable: source.variable,
			});
		case "model_output":
			return t("assessmentSourceModelOutput", "Model output");
		default:
			return t("assessmentSourceUnknown", "Data source");
	}
}

function humanizeRule(rule: string): string {
	const words = rule.replaceAll("_", " ").trim();
	return words.charAt(0).toUpperCase() + words.slice(1);
}

export function ruleTitle(rule: string, t: AssessmentTranslate): string {
	switch (rule) {
		case "data_to_unapproved_model":
			return t(
				"assessmentRuleDataToUnapprovedModel",
				"Data sent to a model not approved for it",
			);
		case "blocked_model":
			return t("assessmentRuleBlockedModel", "Blocked model");
		case "personal_data_to_unreviewed_model":
			return t(
				"assessmentRulePersonalDataToUnreviewedModel",
				"Personal data sent to an unreviewed model",
			);
		case "personal_data_egress":
			return t(
				"assessmentRulePersonalDataEgress",
				"Personal data leaves the app",
			);
		case "prompt_injection_exfiltration":
			return t(
				"assessmentRulePromptInjectionExfiltration",
				"Prompt injection could leak data",
			);
		case "untrusted_code_execution":
			return t(
				"assessmentRuleUntrustedCodeExecution",
				"Untrusted code execution",
			);
		case "credential_exposure":
			return t("assessmentRuleCredentialExposure", "Credential exposed");
		case "untrusted_system_control":
			return t(
				"assessmentRuleUntrustedSystemControl",
				"Untrusted input controls the system",
			);
		case "oversight_missing":
			return t("assessmentRuleOversightMissing", "No human oversight");
		case "logging_reduced":
			return t("assessmentRuleLoggingReduced", "Logging reduced");
		case "model_needs_review":
			return t("assessmentRuleModelNeedsReview", "Model needs review");
		case "dynamic_model":
			return t("assessmentRuleDynamicModel", "Model chosen at run time");
		case "unknown_effects":
			return t("assessmentRuleUnknownEffects", "Undeclared node effects");
		case "high_failure_rate":
			return t("assessmentRuleHighFailureRate", "Many runs fail");
		case "slow_interactive_runs":
			return t("assessmentRuleSlowInteractiveRuns", "Slow interactive runs");
		case "model_call_in_loop":
			return t("assessmentRuleModelCallInLoop", "AI model called in a loop");
		default:
			return humanizeRule(rule);
	}
}

function formatMs(value: string | undefined): string {
	const ms = Number(value);
	if (!Number.isFinite(ms)) return value ?? "";
	if (ms < 1000) return `${Math.round(ms)} ms`;
	return `${(ms / 1000).toFixed(1)} s`;
}

function secretVariables(finding: IAssessmentFinding): string[] {
	const names = new Set<string>();
	for (const { source } of finding.sources ?? []) {
		if (source.kind === "secret") names.add(source.variable);
	}
	return [...names];
}

/** One plain sentence on why the finding fired, filled from its params. Empty for unknown rules. */
export function explainFinding(
	finding: IAssessmentFinding,
	t: AssessmentTranslate,
): string {
	const params = finding.params ?? {};
	const model = params.model;
	switch (finding.rule) {
		case "data_to_unapproved_model":
			return t(
				"assessmentExplainDataToUnapprovedModel",
				"This node sends {{class}} data to {{model}}, which is not approved for it.",
				{ class: dataClassLabel(params.class, t), model },
			);
		case "blocked_model":
			return t(
				"assessmentExplainBlockedModel",
				"{{model}} is blocked in the model registry.",
				{ model },
			);
		case "personal_data_to_unreviewed_model":
			return !model || model === "dynamic"
				? t(
						"assessmentExplainPersonalDataToDynamicModel",
						"Personal data reaches a model chosen at run time, so nobody can check where it goes.",
					)
				: t(
						"assessmentExplainPersonalDataToUnreviewedModel",
						"Personal data reaches {{model}}, which nobody has reviewed in the model registry.",
						{ model },
					);
		case "personal_data_egress":
			return t(
				"assessmentExplainPersonalDataEgress",
				"Personal data reaches this node unmasked and is sent outside the app.",
			);
		case "prompt_injection_exfiltration":
			return params.via === "output"
				? t(
						"assessmentExplainPromptInjectionOutput",
						"The model reads untrusted content and private data, and its answer is sent out without approval.",
					)
				: t(
						"assessmentExplainPromptInjectionTools",
						"The model reads untrusted content and private data, and its tools can send data out without approval.",
					);
		case "untrusted_code_execution":
			return t(
				"assessmentExplainUntrustedCodeExecution",
				"Untrusted input or model output decides what code this node runs.",
			);
		case "credential_exposure": {
			const variables = secretVariables(finding);
			return variables.length > 0
				? t(
						"assessmentExplainCredentialExposureNamed",
						"The secret {{variables}} reaches this node and can end up in a model prompt or a message.",
						{ variables: variables.join(", ") },
					)
				: t(
						"assessmentExplainCredentialExposure",
						"A secret reaches this node and can end up in a model prompt or a message.",
					);
		}
		case "untrusted_system_control":
			return t(
				"assessmentExplainUntrustedSystemControl",
				"Untrusted input or model output operates the computer, a browser or a device here without approval.",
			);
		case "oversight_missing":
			return t(
				"assessmentExplainOversightMissing",
				"This app is high-risk, and model output reaches this action without a person approving it first.",
			);
		case "logging_reduced":
			return t(
				"assessmentExplainLoggingReduced",
				"This high-risk app logs less than Info, so its runs cannot be traced.",
			);
		case "model_needs_review":
			return t(
				"assessmentExplainModelNeedsReview",
				"{{model}} is not approved in the model registry yet.",
				{ model },
			);
		case "dynamic_model":
			return t(
				"assessmentExplainDynamicModel",
				"The model is picked at run time, so its approval cannot be checked.",
			);
		case "unknown_effects":
			return t("assessmentExplainUnknownEffects", {
				defaultValue_one:
					"This node does not declare what it does, so it cannot be checked.",
				defaultValue_other:
					"{{count}} nodes of this type do not declare what they do, so they cannot be checked.",
				count: Number(params.count ?? 1) || 1,
			});
		case "high_failure_rate":
			return t(
				"assessmentExplainHighFailureRate",
				"{{failures}} of {{runs}} runs failed in the last 30 days ({{rate}} %).",
				{
					failures: params.failures ?? "?",
					runs: params.runs ?? "?",
					rate: params.rate ?? "?",
				},
			);
		case "slow_interactive_runs":
			return t(
				"assessmentExplainSlowInteractiveRuns",
				"One in twenty interactive runs takes longer than {{duration}}.",
				{ duration: formatMs(params.p95Ms) },
			);
		case "model_call_in_loop":
			return t(
				"assessmentExplainModelCallInLoop",
				"This model call runs on every loop pass, so cost and time grow with the data.",
			);
		default:
			return "";
	}
}
