"use client";

import { useTranslation } from "@flow-like/locales";
import { type FormEvent, useId, useMemo, useState } from "react";
import { toast } from "sonner";
import {
	ASSESSMENT_SEVERITIES,
	type IAssessmentPolicy,
} from "../../../../lib/board-assessment";
import { cn } from "../../../../lib/utils";
import { Button } from "../../../ui/button";
import { Input } from "../../../ui/input";
import { Label } from "../../../ui/label";
import { RelativeTime } from "../../../ui/relative-time";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../../../ui/select";
import { Skeleton } from "../../../ui/skeleton";
import { TableCell, TableRow } from "../../../ui/table";
import { QueryErrorState } from "../admin-usage-shared";
import { useGovAssessmentPolicy, useGovSaveAssessmentPolicy } from "./api";
import {
	type RuleSetting,
	type ThresholdDraft,
	type ThresholdProblem,
	applyThresholds,
	ruleSetting,
	thresholdDraft,
	withRuleSetting,
} from "./board-checks-policy";
import { useFindingsCopy } from "./findings-copy";
import { useCanDecide } from "./findings-parts";
import {
	ProjectTable,
	SectionCard,
	TD_CLASS,
	TD_NUM_CLASS,
} from "./project-shared";
import { GovCard } from "./shell";
import type { GovAssessmentPolicy, GovAssessmentRuleStats } from "./types";

const SETTINGS: readonly RuleSetting[] = [
	"default",
	"off",
	...ASSESSMENT_SEVERITIES,
];
const CALIBRATION_PREVIEW = 3;

/** Policies page section: which board checks run, how severe they are, and the run thresholds. */
export function BoardChecksPolicy() {
	const { t } = useTranslation("admin");
	const policy = useGovAssessmentPolicy();
	const canEdit = useCanDecide();
	if (policy.data)
		return (
			<BoardChecksForm
				key={policy.data.updatedAt ?? "default"}
				data={policy.data}
				canEdit={canEdit}
			/>
		);
	if (policy.isError)
		return (
			<QueryErrorState
				message={t(
					"govChecksLoadFailed",
					"The board check settings couldn’t be loaded.",
				)}
				onRetry={() => void policy.refetch()}
				retrying={policy.isFetching}
			/>
		);
	return <Skeleton className="h-96 w-full rounded-xl" />;
}

function useSettingLabel() {
	const { t } = useTranslation("admin");
	const copy = useFindingsCopy();
	return (
		setting: RuleSetting,
		defaultSeverity: GovAssessmentRuleStats["defaultSeverity"],
	) => {
		if (setting === "default")
			return t("govChecksSettingDefault", "Default ({{severity}})", {
				severity: copy.severity(defaultSeverity),
			});
		if (setting === "off") return t("govChecksSettingOff", "Off");
		return copy.severity(setting);
	};
}

function BoardChecksForm({
	data,
	canEdit,
}: {
	data: GovAssessmentPolicy;
	canEdit: boolean;
}) {
	const { t } = useTranslation("admin");
	const save = useGovSaveAssessmentPolicy();
	const [rules, setRules] = useState<IAssessmentPolicy["rules"]>(
		data.policy.rules,
	);
	const [thresholds, setThresholds] = useState<ThresholdDraft>(() =>
		thresholdDraft(data.policy),
	);
	const [problems, setProblems] = useState<ThresholdProblem[]>([]);
	const [dirty, setDirty] = useState(false);

	const changeRule = (id: string, setting: RuleSetting) => {
		setRules((current) => withRuleSetting(current, id, setting));
		setDirty(true);
	};
	const changeThreshold = (key: ThresholdProblem, value: string) => {
		setThresholds((current) => ({ ...current, [key]: value }));
		setProblems((current) => current.filter((problem) => problem !== key));
		setDirty(true);
	};

	const submit = (event: FormEvent) => {
		event.preventDefault();
		const result = applyThresholds({ ...data.policy, rules }, thresholds);
		setProblems(result.problems);
		if (!result.policy) return;
		save.mutate(result.policy, {
			onSuccess: () => {
				toast.success(t("govChecksSaved", "Board checks saved"));
				setDirty(false);
			},
		});
	};

	return (
		<form onSubmit={submit} className="flex flex-col gap-4">
			<SectionCard
				id="gov-board-checks"
				title={t("govProjectTabChecks", "Board checks")}
				note={
					data.updatedAt ? (
						<>
							{t("govChecksChanged", "last changed")}{" "}
							<RelativeTime value={data.updatedAt} />
						</>
					) : (
						t("govChecksBuiltInDefaults", "built-in defaults")
					)
				}
			>
				<p className="px-5 pb-3 text-sm text-muted-foreground">
					{t(
						"govChecksIntro",
						"Every board is checked for what it does with data. Switch a check off or change how much it counts. Open findings set a board’s grade: blocking ones stop publishing, high ones need action.",
					)}
				</p>
				<Calibration rules={data.rules} />
				<RulesTable
					stats={data.rules}
					rules={rules}
					canEdit={canEdit}
					onChange={changeRule}
				/>
			</SectionCard>
			<Thresholds
				draft={thresholds}
				problems={problems}
				canEdit={canEdit}
				onChange={changeThreshold}
			/>
			{save.error ? (
				<p
					role="alert"
					className="rounded-lg border border-critical-line bg-critical-bg px-3 py-2 text-sm text-critical"
				>
					{save.error.message ||
						t("govChecksSaveFailed", "The settings couldn’t be saved.")}
				</p>
			) : null}
			{canEdit ? (
				<div className="flex items-center gap-3">
					<Button type="submit" disabled={!dirty || save.isPending}>
						{save.isPending
							? t("govReviewsSaving", "Saving…")
							: t("govChecksSave", "Save board checks")}
					</Button>
					{dirty ? (
						<span className="text-xs text-muted-foreground">
							{t("govChecksUnsaved", "Unsaved changes")}
						</span>
					) : null}
				</div>
			) : (
				<p className="text-xs text-muted-foreground">
					{t(
						"govChecksReadOnly",
						"Only reviewers who decide on publishing can change these settings.",
					)}
				</p>
			)}
		</form>
	);
}

/** False positives show where a check misfires; the worst offenders lead. */
function Calibration({ rules }: { rules: GovAssessmentRuleStats[] }) {
	const { t } = useTranslation("admin");
	const copy = useFindingsCopy();
	const noisy = useMemo(
		() =>
			rules
				.filter((rule) => rule.falsePositives > 0)
				.sort((a, b) => b.falsePositives - a.falsePositives),
		[rules],
	);
	if (noisy.length === 0) return null;
	const shown = noisy.slice(0, CALIBRATION_PREVIEW);
	return (
		<div className="mx-5 mb-3 rounded-lg border border-warning-line bg-warning-bg px-3.5 py-3 text-sm">
			<p className="font-semibold text-warning">
				{t("govChecksFalsePositivesTitle", "Checks marked wrong most often")}
			</p>
			<ul className="mt-1.5 flex flex-col gap-0.5">
				{shown.map((rule) => (
					<li key={rule.id}>
						{t(
							"govChecksFalsePositivesLine",
							"{{check}}: {{count}} false positives",
							{
								check: copy.title(rule.id),
								count: rule.falsePositives,
							},
						)}
					</li>
				))}
			</ul>
			<p className="mt-1.5 text-xs text-muted-foreground">
				{t(
					"govChecksFalsePositivesHint",
					"Reviewers marked these findings as wrong. Consider a lower severity or switching the check off.",
				)}
			</p>
		</div>
	);
}

function RulesTable({
	stats,
	rules,
	canEdit,
	onChange,
}: {
	stats: GovAssessmentRuleStats[];
	rules: IAssessmentPolicy["rules"];
	canEdit: boolean;
	onChange: (id: string, setting: RuleSetting) => void;
}) {
	const { t } = useTranslation("admin");
	return (
		<ProjectTable
			minWidth="min-w-[760px]"
			columns={[
				{ key: "check", label: t("govColCheck", "Check") },
				{ key: "setting", label: t("govColSetting", "Setting") },
				{ key: "open", label: t("govColOpen", "Open"), numeric: true },
				{
					key: "accepted",
					label: t("govColAccepted", "Accepted"),
					numeric: true,
				},
				{
					key: "false",
					label: t("govColFalsePositives", "False positives"),
					numeric: true,
				},
			]}
		>
			{stats.map((rule) => (
				<RuleRow
					key={rule.id}
					rule={rule}
					setting={ruleSetting(rules[rule.id])}
					canEdit={canEdit}
					onChange={onChange}
				/>
			))}
		</ProjectTable>
	);
}

function RuleRow({
	rule,
	setting,
	canEdit,
	onChange,
}: {
	rule: GovAssessmentRuleStats;
	setting: RuleSetting;
	canEdit: boolean;
	onChange: (id: string, setting: RuleSetting) => void;
}) {
	const copy = useFindingsCopy();
	const settingLabel = useSettingLabel();
	const title = copy.title(rule.id);
	return (
		<TableRow className={cn(setting === "off" && "text-muted-foreground")}>
			<TableCell className={cn(TD_CLASS, "whitespace-normal")}>
				<div className="font-medium">{title}</div>
				<div className="mt-0.5 text-xs text-muted-foreground">
					{copy.dimension(rule.dimension)}
				</div>
			</TableCell>
			<TableCell className={TD_CLASS}>
				<Select
					value={setting}
					disabled={!canEdit}
					onValueChange={(value) => onChange(rule.id, value as RuleSetting)}
				>
					<SelectTrigger size="sm" aria-label={title} className="min-w-[170px]">
						<SelectValue />
					</SelectTrigger>
					<SelectContent>
						{SETTINGS.map((option) => (
							<SelectItem key={option} value={option}>
								{settingLabel(option, rule.defaultSeverity)}
							</SelectItem>
						))}
					</SelectContent>
				</Select>
			</TableCell>
			<TableCell className={TD_NUM_CLASS}>{rule.open}</TableCell>
			<TableCell className={TD_NUM_CLASS}>{rule.accepted}</TableCell>
			<TableCell
				className={cn(
					TD_NUM_CLASS,
					rule.falsePositives > 0
						? "font-semibold text-warning"
						: "text-muted-foreground/60",
				)}
			>
				{rule.falsePositives}
			</TableCell>
		</TableRow>
	);
}

function Thresholds({
	draft,
	problems,
	canEdit,
	onChange,
}: {
	draft: ThresholdDraft;
	problems: ThresholdProblem[];
	canEdit: boolean;
	onChange: (key: ThresholdProblem, value: string) => void;
}) {
	const { t } = useTranslation("admin");
	const fields: {
		key: ThresholdProblem;
		label: string;
		unit: string;
		error: string;
		step: string;
	}[] = [
		{
			key: "minRuns",
			label: t("govChecksMinRuns", "Runs needed before run checks apply"),
			unit: t("govChecksUnitRuns", "runs in 30 days"),
			error: t("govChecksMinRunsError", "Enter a whole number of 1 or more."),
			step: "1",
		},
		{
			key: "failureRateMedium",
			label: t("govChecksFailureMedium", "Failure rate for a medium finding"),
			unit: "%",
			error: t(
				"govChecksPercentError",
				"Enter a percentage above 0, up to 100.",
			),
			step: "0.1",
		},
		{
			key: "failureRateHigh",
			label: t("govChecksFailureHigh", "Failure rate for a high finding"),
			unit: "%",
			error: t(
				"govChecksFailureHighError",
				"Enter a percentage up to 100, at least the medium one.",
			),
			step: "0.1",
		},
		{
			key: "interactiveP95",
			label: t("govChecksSlowRuns", "Slow when the slowest 5% of runs take"),
			unit: t("govChecksUnitSeconds", "seconds"),
			error: t("govChecksSecondsError", "Enter a number of seconds above 0."),
			step: "0.1",
		},
	];
	return (
		<GovCard aria-labelledby="gov-board-check-runs" className="px-5 py-4">
			<h2 id="gov-board-check-runs" className="text-[15px] font-semibold">
				{t("govChecksRunsTitle", "Run checks")}
			</h2>
			<p className="mt-1 text-sm text-muted-foreground">
				{t(
					"govChecksRunsIntro",
					"Failure and speed findings come from the last 30 days of runs.",
				)}
			</p>
			<div className="mt-3 grid grid-cols-[repeat(auto-fit,minmax(240px,1fr))] gap-4">
				{fields.map(({ key, ...field }) => (
					<ThresholdField
						key={key}
						{...field}
						value={draft[key]}
						invalid={problems.includes(key)}
						disabled={!canEdit}
						onChange={(value) => onChange(key, value)}
					/>
				))}
			</div>
		</GovCard>
	);
}

function ThresholdField({
	label,
	unit,
	error,
	step,
	value,
	invalid,
	disabled,
	onChange,
}: {
	label: string;
	unit: string;
	error: string;
	step: string;
	value: string;
	invalid: boolean;
	disabled: boolean;
	onChange: (value: string) => void;
}) {
	const id = useId();
	return (
		<div className="flex flex-col gap-1.5">
			<Label htmlFor={id} className="text-sm font-normal">
				{label}
			</Label>
			<div className="flex items-center gap-2">
				<Input
					id={id}
					type="number"
					inputMode="decimal"
					min="0"
					step={step}
					value={value}
					disabled={disabled}
					aria-invalid={invalid || undefined}
					aria-describedby={invalid ? `${id}-error` : undefined}
					onChange={(event) => onChange(event.target.value)}
					className="w-28"
				/>
				<span className="text-sm text-muted-foreground">{unit}</span>
			</div>
			{invalid ? (
				<p id={`${id}-error`} role="alert" className="text-xs text-critical">
					{error}
				</p>
			) : null}
		</div>
	);
}
