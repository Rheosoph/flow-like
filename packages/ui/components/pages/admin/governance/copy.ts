"use client";

import { useTranslation } from "@flow-like/locales";
import { useCallback } from "react";
import { formatCost } from "../admin-usage-shared";
import { govHref } from "./links";
import type { GovBoardScores, GovIssue } from "./types";

export interface GovIssueCopy {
	title: string;
	why: string;
	action: string;
	href: string;
}

function param(issue: GovIssue, key: string) {
	const value = issue.params[key];
	return value === undefined ? "" : String(value);
}

function numberParam(issue: GovIssue, key: string) {
	const value = Number(issue.params[key]);
	return Number.isFinite(value) ? value : 0;
}

export function useDimensionLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(dimension: keyof GovBoardScores | string) =>
			({
				security: t("govDimSecurity", "security"),
				privacy: t("govDimPrivacy", "privacy"),
				performance: t("govDimPerformance", "performance"),
				governance: t("govDimGovernance", "governance"),
				reliability: t("govDimReliability", "reliability"),
				cost: t("govDimCost", "cost"),
			})[dimension] ?? dimension,
		[t],
	);
}

/** Turns a server issue into the sentence, reason, action and target shown in lists. */
export function useIssueCopy() {
	const { t } = useTranslation("admin");
	const dimension = useDimensionLabel();
	return useCallback(
		(issue: GovIssue): GovIssueCopy => {
			const model = param(issue, "model");
			const project = govHref.project(issue.appId);
			const compliance = govHref.project(issue.appId, "compliance");
			const uses = govHref.project(issue.appId, "uses");
			switch (issue.kind) {
				case "prohibited_practice":
					return {
						title: t(
							"govIssueProhibited",
							"The assessment declares a banned AI practice",
						),
						why: t(
							"govIssueProhibitedWhy",
							"EU AI Act Art. 5 · can’t be published",
						),
						action: t("govOpen", "Open"),
						href: compliance,
					};
				case "high_risk_not_approved":
					return {
						title: t(
							"govIssueHighRiskOpen",
							"High-risk system without an approved assessment",
						),
						why: t("govIssueHighRiskOpenWhy", "EU AI Act · Annex III"),
						action: t("govOpen", "Open"),
						href: compliance,
					};
				case "model_blocked":
					return {
						title: t("govIssueModelBlocked", "Uses a blocked model"),
						why: model,
						action: t("govFix", "Fix"),
						href: uses,
					};
				case "model_data_not_allowed":
					return {
						title: t(
							"govIssueModelData",
							"Personal data goes to a model not approved for it",
						),
						why: model,
						action: t("govFix", "Fix"),
						href: uses,
					};
				case "assessment_missing":
					return {
						title: t(
							"govIssueAssessmentMissing",
							"Uses AI but has no EU AI Act assessment",
						),
						why: t(
							"govIssueAssessmentMissingWhy",
							"the owner fills it in from the app",
						),
						action: t("govOpen", "Open"),
						href: compliance,
					};
				case "assessment_sent_back":
					return {
						title: t(
							"govIssueSentBack",
							"Assessment was sent back to the owner",
						),
						why:
							param(issue, "note") ||
							t("govIssueSentBackWhy", "waiting for the owner"),
						action: t("govOpen", "Open"),
						href: compliance,
					};
				case "model_needs_review":
					return {
						title: t("govIssueModelReview", "Uses a model nobody has reviewed"),
						why: model,
						action: t("govReview", "Review"),
						href: govHref.models(`${param(issue, "provider")}/${model}`),
					};
				case "model_changed":
					return {
						title: t(
							"govIssueModelChanged",
							"Model changed since it was approved",
						),
						why: model,
						action: t("govReview", "Review"),
						href: uses,
					};
				case "oversight_missing":
					return {
						title: t(
							"govIssueOversight",
							"High-risk system without confirmed human oversight",
						),
						why: t("govIssueOversightWhy", "EU AI Act Art. 14"),
						action: t("govOpen", "Open"),
						href: compliance,
					};
				case "transparency_open":
					return {
						title: t(
							"govIssueTransparency",
							"People aren’t told they are dealing with an AI",
						),
						why: t("govIssueTransparencyWhy", "EU AI Act Art. 50"),
						action: t("govOpen", "Open"),
						href: compliance,
					};
				case "low_score":
					return {
						title: t(
							"govIssueLowScore",
							"A board scores {{score}} of 10 on {{dimension}}",
							{
								score: numberParam(issue, "score"),
								dimension: dimension(param(issue, "dimension")),
							},
						),
						why: param(issue, "board"),
						action: t("govOpen", "Open"),
						href: uses,
					};
				case "over_budget":
					return {
						title: t(
							"govIssueOverBudget",
							"Over its monthly budget ({{percent}}%)",
							{
								percent: numberParam(issue, "percent"),
							},
						),
						why: t("govIssueBudgetWhy", "{{used}} of {{limit}}", {
							used: formatCost(numberParam(issue, "usedMicros")),
							limit: formatCost(numberParam(issue, "limitMicros")),
						}),
						action: t("govOpen", "Open"),
						href: govHref.project(issue.appId, "cost"),
					};
				case "near_budget":
					return {
						title: t(
							"govIssueNearBudget",
							"Used {{percent}}% of its monthly budget",
							{
								percent: numberParam(issue, "percent"),
							},
						),
						why: t("govIssueBudgetWhy", "{{used}} of {{limit}}", {
							used: formatCost(numberParam(issue, "usedMicros")),
							limit: formatCost(numberParam(issue, "limitMicros")),
						}),
						action: t("govOpen", "Open"),
						href: govHref.project(issue.appId, "cost"),
					};
				case "rereview_due":
					return {
						title: t("govIssueRereview", "Re-review is due"),
						why: t("govIssueRereviewWhy", "the last approval is getting old"),
						action: t("govOpen", "Open"),
						href: compliance,
					};
				default:
					return {
						title: issue.kind,
						why: "",
						action: t("govOpen", "Open"),
						href: project,
					};
			}
		},
		[t, dimension],
	);
}
