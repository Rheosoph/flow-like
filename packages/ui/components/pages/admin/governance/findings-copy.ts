"use client";

import { useTranslation } from "@flow-like/locales";
import type { TFunction } from "i18next";
import { useMemo } from "react";
import type {
	IAcceptanceKind,
	IAssessmentDimension,
	IAssessmentFinding,
	IAssessmentSeverity,
	IAssessmentSource,
} from "../../../../lib/board-assessment";

export type AdminTranslate = TFunction<"admin">;

export interface FindingCopy {
	title: string;
	explanation: string;
}

type FindingText = Pick<IAssessmentFinding, "rule" | "params">;

function param(finding: FindingText, key: string) {
	return finding.params?.[key] ?? "";
}

function humanize(rule: string) {
	const text = rule.replace(/_/g, " ").trim();
	return text.charAt(0).toUpperCase() + text.slice(1);
}

function seconds(ms: string) {
	const value = Number(ms);
	return Number.isFinite(value) ? String(Math.round(value / 100) / 10) : ms;
}

export function dataClassLabel(t: AdminTranslate, dataClass: string) {
	switch (dataClass) {
		case "public":
			return t("govDataPublic", "Public");
		case "internal":
			return t("govDataInternal", "Internal");
		case "personal":
			return t("govDataPersonal", "Personal");
		case "sensitive":
			return t("govDataSensitive", "Sensitive");
		default:
			return dataClass;
	}
}

/** Short title of a board check, also used on the Policies page. */
export function findingTitle(t: AdminTranslate, rule: string): string {
	switch (rule) {
		case "data_to_unapproved_model":
			return t(
				"govFindingDataToUnapprovedModel",
				"Data goes to a model not approved for it",
			);
		case "blocked_model":
			return t("govFindingBlockedModel", "Uses a blocked model");
		case "personal_data_to_unreviewed_model":
			return t(
				"govFindingPersonalDataToUnreviewedModel",
				"Personal data goes to an unreviewed model",
			);
		case "personal_data_egress":
			return t(
				"govFindingPersonalDataEgress",
				"Personal data leaves the organization",
			);
		case "prompt_injection_exfiltration":
			return t(
				"govFindingPromptInjection",
				"Outside content could make the AI leak data",
			);
		case "untrusted_code_execution":
			return t(
				"govFindingUntrustedCode",
				"Runs code that comes from outside or from the AI",
			);
		case "credential_exposure":
			return t(
				"govFindingCredentialExposure",
				"A secret reaches an AI model or a message",
			);
		case "untrusted_system_control":
			return t(
				"govFindingUntrustedSystemControl",
				"Outside content or the AI controls a system",
			);
		case "oversight_missing":
			return t(
				"govFindingOversightMissing",
				"AI output acts without human approval",
			);
		case "logging_reduced":
			return t(
				"govFindingLoggingReduced",
				"Logging is reduced on a high-risk system",
			);
		case "model_needs_review":
			return t(
				"govFindingModelNeedsReview",
				"Uses a model nobody has reviewed",
			);
		case "dynamic_model":
			return t("govFindingDynamicModel", "Picks its model while running");
		case "unknown_effects":
			return t("govFindingUnknownEffects", "Node that can’t be checked");
		case "high_failure_rate":
			return t("govFindingHighFailureRate", "Runs fail often");
		case "slow_interactive_runs":
			return t("govFindingSlowRuns", "People wait a long time for it");
		case "model_call_in_loop":
			return t("govFindingModelInLoop", "Calls an AI model inside a loop");
		default:
			return humanize(rule);
	}
}

function findingExplanation(t: AdminTranslate, finding: FindingText): string {
	const model = param(finding, "model");
	switch (finding.rule) {
		case "data_to_unapproved_model":
			return t(
				"govFindingDataToUnapprovedModelWhy",
				"{{class}} data reaches {{model}}, which may not see it.",
				{ class: dataClassLabel(t, param(finding, "class")), model },
			);
		case "blocked_model":
			return t(
				"govFindingBlockedModelWhy",
				"The board sends data to {{model}}, which is blocked.",
				{ model },
			);
		case "personal_data_to_unreviewed_model":
			return model === "dynamic"
				? t(
						"govFindingPersonalDataToRuntimeModelWhy",
						"Personal data reaches a model that is only picked while the board runs, so nobody can review it in advance.",
					)
				: t(
						"govFindingPersonalDataToUnreviewedModelWhy",
						"Personal data reaches {{model}}, which nobody has reviewed yet.",
						{ model },
					);
		case "personal_data_egress":
			return t(
				"govFindingPersonalDataEgressWhy",
				"Personal data is sent to an outside address or in a message without being masked first.",
			);
		case "prompt_injection_exfiltration":
			return param(finding, "via") === "output"
				? t(
						"govFindingPromptInjectionOutputWhy",
						"The AI reads outside content and private data, and its answer is sent out without a person checking it. Instructions hidden in that content could make it leak the data.",
					)
				: t(
						"govFindingPromptInjectionToolsWhy",
						"The AI reads outside content and private data, and its tools can send data out. Instructions hidden in that content could make it leak the data.",
					);
		case "untrusted_code_execution":
			return t(
				"govFindingUntrustedCodeWhy",
				"Code or a query built from outside content or AI output runs without a check.",
			);
		case "credential_exposure":
			return t(
				"govFindingCredentialExposureWhy",
				"The value of a secret variable is passed to an AI model or written into a message.",
			);
		case "untrusted_system_control":
			return t(
				"govFindingUntrustedSystemControlWhy",
				"Outside content or AI output steers a browser, the computer or a device without a person approving it.",
			);
		case "oversight_missing":
			return t(
				"govFindingOversightMissingWhy",
				"This is a high-risk system, and AI output leads to an action that no person approves first.",
			);
		case "logging_reduced":
			return t(
				"govFindingLoggingReducedWhy",
				"The board only logs warnings and errors, so runs of this high-risk system can’t be traced in full.",
			);
		case "model_needs_review":
			return t(
				"govFindingModelNeedsReviewWhy",
				"{{model}} isn’t reviewed yet. Review it under Models.",
				{ model },
			);
		case "dynamic_model":
			return t(
				"govFindingDynamicModelWhy",
				"The model is only chosen at run time, so the checks can’t see which one is used.",
			);
		case "unknown_effects":
			return t(
				"govFindingUnknownEffectsWhy",
				"Flow-Like doesn’t know what these {{count}} nodes do with data, so the checks can’t cover them.",
				{ count: Math.max(Number(param(finding, "count")) || 1, 1) },
			);
		case "high_failure_rate":
			return t(
				"govFindingHighFailureRateWhy",
				"{{failures}} of {{runs}} runs failed in the last 30 days ({{rate}}%).",
				{
					failures: param(finding, "failures"),
					runs: param(finding, "runs"),
					rate: param(finding, "rate"),
				},
			);
		case "slow_interactive_runs":
			return t(
				"govFindingSlowRunsWhy",
				"People wait for this board, and the slowest 5% of its runs take {{seconds}} s or longer.",
				{ seconds: seconds(param(finding, "p95Ms")) },
			);
		case "model_call_in_loop":
			return t(
				"govFindingModelInLoopWhy",
				"The model is called once per item, so cost and run time grow with the amount of data.",
			);
		default:
			return "";
	}
}

/** Title and one plain sentence for a finding, filled from its params. */
export function findingCopy(
	t: AdminTranslate,
	finding: FindingText,
): FindingCopy {
	return {
		title: findingTitle(t, finding.rule),
		explanation: findingExplanation(t, finding),
	};
}

export function dimensionLabel(
	t: AdminTranslate,
	dimension: IAssessmentDimension | string,
) {
	switch (dimension) {
		case "security":
			return t("govFindingDimSecurity", "Security");
		case "privacy":
			return t("govFindingDimPrivacy", "Privacy");
		case "governance":
			return t("govFindingDimGovernance", "Governance");
		case "reliability":
			return t("govFindingDimReliability", "Reliability");
		case "performance":
			return t("govFindingDimPerformance", "Performance");
		case "cost":
			return t("govFindingDimCost", "Cost");
		default:
			return humanize(dimension);
	}
}

export function severityLabel(
	t: AdminTranslate,
	severity: IAssessmentSeverity,
) {
	switch (severity) {
		case "blocking":
			return t("govFindingSeverityBlocking", "Blocking");
		case "high":
			return t("govFindingSeverityHigh", "High");
		case "medium":
			return t("govFindingSeverityMedium", "Medium");
		case "low":
			return t("govFindingSeverityLow", "Low");
	}
}

export function sourceLabel(t: AdminTranslate, source: IAssessmentSource) {
	switch (source.kind) {
		case "table":
			return t("govFindingSourceTable", "table “{{name}}”", {
				name: source.name,
			});
		case "stored_data":
			return t("govFindingSourceStored", "stored data");
		case "inbound":
			return t("govFindingSourceInbound", "what people send in");
		case "untrusted":
			return t("govFindingSourceUntrusted", "outside content");
		case "secret":
			return t("govFindingSourceSecret", "secret “{{variable}}”", {
				variable: source.variable,
			});
		case "model_output":
			return t("govFindingSourceModel", "AI output");
	}
}

export function acceptanceKindLabel(t: AdminTranslate, kind: IAcceptanceKind) {
	return kind === "false_positive"
		? t("govFindingKindFalsePositive", "False positive")
		: t("govFindingKindAcceptedRisk", "Risk accepted");
}

export function useFindingsCopy() {
	const { t } = useTranslation("admin");
	return useMemo(
		() => ({
			title: (rule: string) => findingTitle(t, rule),
			finding: (finding: FindingText) => findingCopy(t, finding),
			dimension: (dimension: IAssessmentDimension | string) =>
				dimensionLabel(t, dimension),
			severity: (severity: IAssessmentSeverity) => severityLabel(t, severity),
			source: (source: IAssessmentSource) => sourceLabel(t, source),
			kind: (kind: IAcceptanceKind) => acceptanceKindLabel(t, kind),
		}),
		[t],
	);
}
