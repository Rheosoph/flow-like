"use client";

import { useTranslation } from "@flow-like/locales";
import { useCallback } from "react";
import type { GovDuty, GovDutyStatus } from "./types";

/** EU AI Act duty ids in the order the register lists them. */
export const DUTY_IDS = [
	"ai_literacy",
	"risk_management",
	"data_governance",
	"technical_documentation",
	"logging",
	"instructions",
	"human_oversight",
	"accuracy",
	"conformity_registration",
	"fria",
	"disclose_ai_interaction",
	"label_generated_content",
	"disclose_emotion_biometric",
] as const;

export function useDutyTitle() {
	const { t } = useTranslation("admin");
	return useCallback(
		(id: string): string =>
			({
				ai_literacy: t("govDutyAiLiteracy", "AI basics for staff"),
				risk_management: t("govDutyRiskManagement", "Risk management"),
				data_governance: t("govDutyDataGovernance", "Data quality and bias"),
				technical_documentation: t(
					"govDutyTechnicalDocumentation",
					"Technical documentation",
				),
				logging: t("govDutyLogging", "Automatic logs"),
				instructions: t(
					"govDutyInstructions",
					"Instructions for the people who use it",
				),
				human_oversight: t("govDutyHumanOversight", "Human oversight"),
				accuracy: t("govDutyAccuracy", "Accuracy and robustness"),
				conformity_registration: t(
					"govDutyConformityRegistration",
					"Conformity check, declaration and EU registration",
				),
				fria: t("govDutyFria", "Rights impact assessment"),
				disclose_ai_interaction: t(
					"govDutyDiscloseAiInteraction",
					"Tell people they talk to an AI",
				),
				label_generated_content: t(
					"govDutyLabelGeneratedContent",
					"Mark AI-generated content",
				),
				disclose_emotion_biometric: t(
					"govDutyDiscloseEmotionBiometric",
					"Tell people about emotion or biometric analysis",
				),
			})[id] ?? id,
		[t],
	);
}

const COUNTED: ReadonlySet<GovDutyStatus> = new Set([
	"todo",
	"done",
	"platform",
]);

/** Duties that count towards progress: not_needed and untracked are left out; platform counts as done. */
export function countDuties(duties: readonly GovDuty[]) {
	let done = 0;
	let total = 0;
	for (const duty of duties) {
		if (!COUNTED.has(duty.status)) continue;
		total += 1;
		if (duty.status !== "todo") done += 1;
	}
	return { done, total };
}

export function firstOpenDuty(duties: readonly GovDuty[]) {
	return duties.find((duty) => duty.status === "todo") ?? null;
}

/** Sort rank of a duty id: known ids in register order, unknown ids after them. */
export function dutyRank(id: string) {
	const index = (DUTY_IDS as readonly string[]).indexOf(id);
	return index === -1 ? DUTY_IDS.length : index;
}
