"use client";

import { useTranslation } from "@flow-like/locales";
import { useCallback, useMemo } from "react";
import { useRiskLabel } from "./chips";
import type {
	GovChange,
	GovCheckId,
	GovReason,
	GovReviewDetail,
	GovReviewKind,
	GovRisk,
	GovSeverity,
} from "./types";

export const REVIEW_KINDS: readonly GovReviewKind[] = [
	"publication",
	"suite",
	"assessment",
	"model",
];

export function parseReviewKind(value: string | null): GovReviewKind | "all" {
	return REVIEW_KINDS.find((kind) => kind === value) ?? "all";
}

export function isOnHold(status: string) {
	return status.toLowerCase().replace(/[^a-z]/g, "") === "onhold";
}

export const CHANGE_DOT: Record<GovSeverity | "info", string> = {
	blocking: "bg-critical-solid",
	action: "bg-warning-solid",
	upcoming: "bg-unknown-solid",
	info: "bg-muted-foreground/40",
};

export function useReviewKindLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(kind: GovReviewKind, plural = false) =>
			plural
				? {
						publication: t("govReviewsKindPublishing", "Publishing"),
						suite: t("govReviewsKindSuites", "Suites"),
						assessment: t("govReviewsKindAssessments", "Assessments"),
						model: t("govReviewsKindModels", "Models"),
					}[kind]
				: {
						publication: t("govReviewsKindPublishing", "Publishing"),
						suite: t("govReviewsKindSuite", "Suite"),
						assessment: t("govReviewsKindAssessment", "Assessment"),
						model: t("govReviewsKindModel", "Model"),
					}[kind],
		[t],
	);
}

type Visibility =
	| "public"
	| "public_request"
	| "private"
	| "prototype"
	| "offline";

function normalizeVisibility(
	value: string | number | null | undefined,
): Visibility | null {
	if (value === null || value === undefined) return null;
	switch (
		String(value)
			.toLowerCase()
			.replace(/[^a-z]/g, "")
	) {
		case "public":
			return "public";
		case "publicrequestaccess":
		case "publicrequest":
		case "publiconrequest":
			return "public_request";
		case "private":
			return "private";
		case "prototype":
			return "prototype";
		case "offline":
			return "offline";
		default:
			return null;
	}
}

export function useVisibilityCopy() {
	const { t } = useTranslation("admin");
	const label = useCallback(
		(value: string | number | null | undefined) => {
			const visibility = normalizeVisibility(value);
			if (!visibility)
				return value === null || value === undefined ? "" : String(value);
			return {
				public: t("govVisibilityPublic", "Public"),
				public_request: t("govVisibilityPublicRequest", "Public on request"),
				private: t("govVisibilityPrivate", "Private"),
				prototype: t("govVisibilityPrototype", "Prototype"),
				offline: t("govVisibilityOffline", "Offline"),
			}[visibility];
		},
		[t],
	);
	const audience = useCallback(
		(value: string | number | null | undefined) => {
			const visibility = normalizeVisibility(value);
			if (!visibility) return "";
			return {
				public: t("govAudiencePublic", "Anyone can find, install and run it."),
				public_request: t(
					"govAudiencePublicRequest",
					"Anyone can find it and ask the team for access.",
				),
				private: t("govAudiencePrivate", "Only invited members can use it."),
				prototype: t("govAudiencePrototype", "Only the team can try it."),
				offline: t("govAudienceOffline", "Nobody can open it."),
			}[visibility];
		},
		[t],
	);
	const makeTitle = useCallback(
		(app: string, value: string | null) => {
			switch (normalizeVisibility(value)) {
				case "public":
					return t("govReviewsMakePublic", "Make {{app}} public", { app });
				case "public_request":
					return t(
						"govReviewsMakePublicRequest",
						"Make {{app}} public on request",
						{
							app,
						},
					);
				case "private":
					return t("govReviewsMakePrivate", "Make {{app}} private", { app });
				case "prototype":
					return t("govReviewsMakePrototype", "Make {{app}} a prototype", {
						app,
					});
				case "offline":
					return t("govReviewsMakeOffline", "Take {{app}} offline", { app });
				default:
					return t("govReviewsPublishApp", "Publish {{app}}", { app });
			}
		},
		[t],
	);
	return useMemo(
		() => ({ label, audience, makeTitle }),
		[label, audience, makeTitle],
	);
}

export function useReviewTitle() {
	const { t } = useTranslation("admin");
	const visibility = useVisibilityCopy();
	return useCallback(
		(detail: Pick<GovReviewDetail, "item" | "model">) => {
			const { item } = detail;
			switch (item.kind) {
				case "publication":
					return visibility.makeTitle(item.title, item.targetVisibility);
				case "suite":
					return t("govReviewsSuiteTitle", "Publish the suite {{name}}", {
						name: item.title,
					});
				case "assessment":
					return t(
						"govReviewsAssessmentTitle",
						"{{app}} · EU AI Act assessment",
						{
							app: item.title,
						},
					);
				case "model":
					return t("govReviewsModelTitle", "Approve {{model}}", {
						model: detail.model?.modelId ?? item.title,
					});
				default:
					return item.title;
			}
		},
		[t, visibility],
	);
}

function text(params: GovChange["params"], key: string) {
	const value = params[key];
	return value === undefined ? "" : String(value);
}

export function useChangeCopy() {
	const { t } = useTranslation("admin");
	const visibility = useVisibilityCopy();
	const riskLabel = useRiskLabel();
	return useCallback(
		(change: GovChange) => {
			const { params } = change;
			switch (change.kind) {
				case "visibility": {
					const from = visibility.label(params.from);
					const to = visibility.label(params.to);
					const audience = visibility.audience(params.to);
					return from
						? t(
								"govChangeVisibility",
								"Goes from {{from}} to {{to}}. {{audience}}",
								{
									from,
									to,
									audience,
								},
							)
						: t("govChangeVisibilityNew", "Becomes {{to}}. {{audience}}", {
								to,
								audience,
							});
				}
				case "unreviewed_model":
					return t(
						"govChangeUnreviewedModel",
						"Uses {{model}}, which nobody has reviewed.",
						{
							model: text(params, "model"),
						},
					);
				case "runtime_model":
					return t(
						"govChangeRuntimeModel",
						"The model is picked while it runs, so it can change without a review.",
					);
				case "personal_data":
					return t("govChangePersonalData", "It works with personal data.");
				case "suite_apps":
					return t(
						"govChangeSuiteApps",
						"Publishes {{count}} apps together as one suite.",
						{
							count: Number(params.count) || 0,
						},
					);
				case "assessment_risk":
					return t(
						"govChangeAssessmentRisk",
						"The assessment rates it {{risk}}.",
						{
							risk:
								riskLabel(text(params, "risk") as GovRisk) ??
								text(params, "risk"),
						},
					);
				default:
					return change.kind;
			}
		},
		[t, visibility, riskLabel],
	);
}

export function useCheckCopy() {
	const { t } = useTranslation("admin");
	return useCallback(
		(id: GovCheckId) =>
			({
				assessment_ready: t(
					"govCheckAssessmentReady",
					"The EU AI Act assessment is submitted",
				),
				models_approved: t("govCheckModelsApproved", "Every model is approved"),
				data_allowed: t(
					"govCheckDataAllowed",
					"Every model may see the data it gets",
				),
				no_blocking_issues: t("govCheckNoBlocking", "No blocking issue"),
				board_checks_ok: t(
					"govCheckBoardsOk",
					"No board has an open high or blocking finding",
				),
			})[id] ?? id,
		[t],
	);
}

export function useReasonLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(reason: GovReason) =>
			({
				model_choice: t("govReasonModelChoice", "Model choice"),
				personal_data: t("govReasonPersonalData", "Personal data"),
				human_oversight: t("govReasonHumanOversight", "Human oversight"),
				ai_notice: t("govReasonAiNotice", "AI notice"),
				documents: t("govReasonDocuments", "Documents"),
				store_listing: t("govReasonStoreListing", "Store listing"),
			})[reason],
		[t],
	);
}

export function useThreadStatusLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(status: string) => {
			switch (status.toLowerCase().replace(/[^a-z]/g, "")) {
				case "approved":
				case "accepted":
					return t("govThreadApproved", "Approved");
				case "rejected":
					return t("govThreadRejected", "Rejected");
				case "sendback":
				case "sentback":
				case "changesrequested":
					return t("govThreadSentBack", "Sent back");
				case "hold":
				case "onhold":
					return t("govReviewsOnHold", "On hold");
				case "pending":
				case "submitted":
				case "requested":
					return t("govThreadRequested", "Sent for review");
				default:
					return status.replace(/_/g, " ");
			}
		},
		[t],
	);
}
