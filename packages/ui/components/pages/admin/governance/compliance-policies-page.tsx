"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
import { useCallback, useMemo, useState } from "react";
import { cn } from "../../../../lib/utils";
import { Skeleton } from "../../../ui/skeleton";
import {
	Table,
	TableBody,
	TableCell,
	TableHead,
	TableHeader,
	TableRow,
} from "../../../ui/table";
import { QueryErrorState } from "../admin-usage-shared";
import { useGovRules } from "./api";
import { StatusChip } from "./chips";
import { ComplianceHeader } from "./compliance-ai-act-page";
import { BoardChecksPolicy } from "./compliance-board-checks";
import { govHref } from "./links";
import { GovCard, GovernanceShell } from "./shell";
import type { GovRule, GovRuleEnforcement } from "./types";

const AFFECTED_PREVIEW = 12;

interface RuleCondition {
	joiner: "when" | "and";
	text: string;
}

interface RuleCopy {
	title: string;
	when: RuleCondition[];
}

function when(text: string, and?: string): RuleCondition[] {
	return and
		? [
				{ joiner: "when", text },
				{ joiner: "and", text: and },
			]
		: [{ joiner: "when", text }];
}

function useRuleCopy() {
	const { t } = useTranslation("admin");
	return useCallback(
		(id: string): RuleCopy => {
			switch (id) {
				case "no_prohibited":
					return {
						title: t("govRuleNoProhibited", "No banned AI practices"),
						when: when(
							t(
								"govRuleNoProhibitedWhen",
								"the assessment declares a banned practice",
							),
						),
					};
				case "blocked_models":
					return {
						title: t("govRuleBlockedModels", "Blocked models aren’t used"),
						when: when(
							t("govRuleBlockedModelsWhen", "a board uses a model you blocked"),
						),
					};
				case "personal_data_models":
					return {
						title: t(
							"govRulePersonalDataModels",
							"Personal data only goes to models approved for it",
						),
						when: when(
							t(
								"govRulePersonalDataModelsWhen",
								"a project handles personal data",
							),
							t(
								"govRulePersonalDataModelsAnd",
								"its model may not see personal data",
							),
						),
					};
				case "reviewed_models":
					return {
						title: t("govRuleReviewedModels", "Every model in use is reviewed"),
						when: when(
							t(
								"govRuleReviewedModelsWhen",
								"a project uses a model nobody has reviewed, or one that changed since its review",
							),
						),
					};
				case "ai_assessment":
					return {
						title: t(
							"govRuleAiAssessment",
							"Projects that use AI have an EU AI Act assessment",
						),
						when: when(
							t("govRuleAiAssessmentWhen", "a project uses AI"),
							t(
								"govRuleAiAssessmentAnd",
								"has no assessment, or it was sent back",
							),
						),
					};
				case "high_risk_review":
					return {
						title: t(
							"govRuleHighRiskReview",
							"High-risk systems are approved and overseen by people",
						),
						when: when(
							t("govRuleHighRiskReviewWhen", "the project is high-risk"),
							t(
								"govRuleHighRiskReviewAnd",
								"its assessment isn’t approved or human oversight isn’t confirmed",
							),
						),
					};
				case "ai_notice":
					return {
						title: t(
							"govRuleAiNotice",
							"People are told when they deal with an AI",
						),
						when: when(
							t(
								"govRuleAiNoticeWhen",
								"a project chats with people or generates content",
							),
							t("govRuleAiNoticeAnd", "the owner hasn’t confirmed the notice"),
						),
					};
				case "rereview":
					return {
						title: t(
							"govRuleRereview",
							"Review high-risk every 90 days, limited every 180",
						),
						when: when(
							t("govRuleRereviewWhen", "the last approval is older than that"),
						),
					};
				case "board_checks":
					return {
						title: t("govRuleBoardChecks", "Boards pass their checks"),
						when: when(
							t(
								"govRuleBoardChecksWhen",
								"a board has an open blocking or high finding",
							),
						),
					};
				case "budget":
					return {
						title: t("govRuleBudget", "Stay within the monthly budget"),
						when: when(
							t("govRuleBudgetWhen", "spend passes 80% of the budget"),
						),
					};
				default:
					return { title: id, when: [] };
			}
		},
		[t],
	);
}

function useEnforcementCopy() {
	const { t } = useTranslation("admin");
	return useCallback(
		(enforcement: GovRuleEnforcement) =>
			enforcement === "stops_publishing"
				? {
						label: t("govEnforceStopsPublishing", "Stops publishing"),
						detail: t(
							"govEnforceStopsPublishingDetail",
							"The project can’t be approved for publishing until it’s fixed.",
						),
					}
				: {
						label: t("govEnforceWarns", "Warns"),
						detail: t(
							"govEnforceWarnsDetail",
							"The project gets an issue and its owner sees it.",
						),
					},
		[t],
	);
}

function EnforcementChip({ enforcement }: { enforcement: GovRuleEnforcement }) {
	const copy = useEnforcementCopy();
	return (
		<StatusChip tone={enforcement === "stops_publishing" ? "action" : "muted"}>
			{copy(enforcement).label}
		</StatusChip>
	);
}

export function GovernancePoliciesPage() {
	const { t } = useTranslation("admin");
	const rules = useGovRules();
	const items = rules.data?.items;
	const [selectedId, setSelectedId] = useState<string | null>(null);
	const selected = useMemo(
		() => items?.find((rule) => rule.id === selectedId) ?? items?.[0] ?? null,
		[items, selectedId],
	);

	return (
		<GovernanceShell section="compliance">
			<div className="flex flex-col gap-4">
				<ComplianceHeader current="policies" />
				<p className="text-sm text-muted-foreground">
					{t(
						"govPoliciesIntro",
						"House rules every project is checked against. When a rule is broken, the project gets an issue.",
					)}
				</p>
			</div>
			{items ? (
				items.length === 0 ? (
					<GovCard className="p-6 text-sm text-muted-foreground">
						{t("govRulesEmpty", "No rules are set up for this hub yet.")}
					</GovCard>
				) : (
					<div className="flex flex-wrap items-start gap-6">
						<RulesTable
							rules={items}
							selectedId={selected?.id ?? null}
							onSelect={setSelectedId}
						/>
						{selected ? <RulePanel rule={selected} /> : null}
					</div>
				)
			) : rules.isError ? (
				<QueryErrorState
					message={t("govRulesLoadFailed", "The rules couldn’t be loaded.")}
					onRetry={() => void rules.refetch()}
					retrying={rules.isFetching}
				/>
			) : (
				<PoliciesSkeleton />
			)}
			<BoardChecksPolicy />
		</GovernanceShell>
	);
}

const HEAD = "px-3.5 text-xs font-medium text-muted-foreground";
const CELL = "px-3.5 py-3";

function RulesTable({
	rules,
	selectedId,
	onSelect,
}: {
	rules: GovRule[];
	selectedId: string | null;
	onSelect: (id: string) => void;
}) {
	const { t } = useTranslation("admin");
	const ruleCopy = useRuleCopy();
	return (
		<GovCard
			aria-label={t("govRules", "Rules")}
			className="min-w-0 flex-[999_1_600px] overflow-hidden"
		>
			<Table className="min-w-[560px]">
				<TableHeader>
					<TableRow className="hover:bg-transparent">
						<TableHead className={HEAD}>{t("govColRule", "Rule")}</TableHead>
						<TableHead className={HEAD}>
							{t("govColIfBroken", "If broken")}
						</TableHead>
						<TableHead className={cn(HEAD, "text-right")}>
							{t("govColOpenIssues", "Open issues")}
						</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{rules.map((rule) => {
						const active = rule.id === selectedId;
						return (
							<TableRow
								key={rule.id}
								className={cn(active && "bg-primary/5 hover:bg-primary/5")}
							>
								<TableCell className={cn(CELL, "whitespace-normal")}>
									<button
										type="button"
										aria-pressed={active}
										onClick={() => onSelect(rule.id)}
										className="text-left font-medium text-foreground hover:underline"
									>
										{ruleCopy(rule.id).title}
									</button>
								</TableCell>
								<TableCell className={CELL}>
									<EnforcementChip enforcement={rule.enforcement} />
								</TableCell>
								<TableCell
									className={cn(
										CELL,
										"text-right font-semibold tabular-nums",
										rule.openIssues === 0
											? "text-muted-foreground/60"
											: rule.enforcement === "stops_publishing"
												? "text-critical"
												: "text-warning",
									)}
								>
									{rule.openIssues}
								</TableCell>
							</TableRow>
						);
					})}
				</TableBody>
			</Table>
		</GovCard>
	);
}

function RulePanel({ rule }: { rule: GovRule }) {
	const { t } = useTranslation("admin");
	const copy = useRuleCopy()(rule.id);
	const enforcement = useEnforcementCopy()(rule.enforcement);
	return (
		<GovCard
			aria-labelledby="gov-rule-title"
			className="flex min-w-0 flex-[1_1_380px] flex-col gap-[18px] p-5"
		>
			<h2 id="gov-rule-title" className="text-lg font-semibold leading-snug">
				{copy.title}
			</h2>
			{copy.when.length > 0 ? (
				<dl className="flex flex-col gap-2">
					{copy.when.map((condition) => (
						<div key={condition.joiner} className="flex items-start gap-2">
							<dt className="w-10 flex-none pt-2 text-sm font-semibold text-muted-foreground">
								{condition.joiner === "when"
									? t("govRuleWhen", "When")
									: t("govRuleAnd", "and")}
							</dt>
							<dd className="min-w-0 flex-1 rounded-lg border px-2.5 py-2 text-sm">
								{condition.text}
							</dd>
						</div>
					))}
				</dl>
			) : null}
			<div>
				<h3 className="mb-2 text-sm font-semibold">
					{t("govRuleThen", "Then")}
				</h3>
				<div className="rounded-lg border border-primary/40 bg-primary/5 px-3 py-2.5 text-sm">
					<span className="font-semibold">{enforcement.label}</span>
					<span className="mt-0.5 block text-xs text-muted-foreground">
						{enforcement.detail}
					</span>
				</div>
			</div>
			<AffectedProjects projects={rule.projects} />
			<p className="text-xs text-muted-foreground">
				{t(
					"govRulesBuiltIn",
					"Rules are built in for now. Editing and run-time enforcement come later.",
				)}
			</p>
		</GovCard>
	);
}

function AffectedProjects({ projects }: { projects: GovRule["projects"] }) {
	const { t } = useTranslation("admin");
	const shown = projects.slice(0, AFFECTED_PREVIEW);
	const hidden = projects.length - shown.length;
	return (
		<div className="rounded-lg border bg-muted/40 px-3.5 py-3 text-sm leading-relaxed">
			<span className="font-semibold">
				{t("govRuleAffects", "Today this affects:")}
			</span>{" "}
			{shown.length === 0 ? (
				t("govRuleAffectsNone", "no project.")
			) : (
				<>
					{shown.map((project, index) => (
						<span key={project.appId}>
							{index > 0 ? ", " : null}
							<Link
								href={govHref.project(project.appId)}
								className="font-medium text-primary hover:underline"
							>
								{project.name}
							</Link>
						</span>
					))}
					{hidden > 0 ? (
						<span className="text-muted-foreground">
							{" "}
							{t("govRuleAffectsMore", "and {{n}} more", { n: hidden })}
						</span>
					) : null}
				</>
			)}
		</div>
	);
}

function PoliciesSkeleton() {
	return (
		<div className="flex flex-wrap items-start gap-6">
			<GovCard className="flex min-w-0 flex-[999_1_600px] flex-col gap-3 p-4">
				{[0, 1, 2, 3, 4, 5, 6, 7].map((index) => (
					<Skeleton key={index} className="h-9 w-full" />
				))}
			</GovCard>
			<Skeleton className="h-80 min-w-0 flex-[1_1_380px] rounded-xl" />
		</div>
	);
}
