"use client";

import { useTranslation } from "@flow-like/locales";
import { useMemo } from "react";
import { cn } from "../../../../lib/utils";
import { TableCell, TableRow } from "../../../ui/table";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../../ui/tooltip";
import {
	formatCompactCount,
	formatCost,
	formatCount,
} from "../admin-usage-shared";
import {
	EmptyNote,
	ProjectTable,
	SectionCard,
	StatCard,
	type StatDetailTone,
	StatGrid,
	TD_CLASS,
	TD_NUM_CLASS,
	formatDate,
	percentOf,
} from "./project-shared";
import type { GovCost, GovSpendRow } from "./types";

const WINDOW_DAYS = 30;
const DAY_MS = 86_400_000;
const DAY_PREFIX = /^\d{4}-\d{2}-\d{2}/;

const PERCENT_FORMAT = new Intl.NumberFormat(undefined, {
	maximumFractionDigits: 1,
});

const DAY_KEY_FORMAT = new Intl.DateTimeFormat(undefined, {
	day: "numeric",
	month: "short",
	timeZone: "UTC",
});

function formatDayKey(day: string | undefined) {
	if (!day) return "";
	const time = Date.parse(day.length === 10 ? `${day}T00:00:00Z` : day);
	return Number.isNaN(time) ? day : DAY_KEY_FORMAT.format(time);
}

interface DayPoint {
	day: string;
	micros: number;
}

/** One point per calendar day of the window, so missing days read as zero. */
function fillWindow(daily: GovCost["daily"]): DayPoint[] {
	if (!daily.every((point) => DAY_PREFIX.test(point.day)))
		return [...daily].sort((a, b) => a.day.localeCompare(b.day));
	const byDay = new Map<string, number>();
	for (const point of daily) {
		const key = point.day.slice(0, 10);
		byDay.set(key, (byDay.get(key) ?? 0) + point.micros);
	}
	const today = new Date().toISOString().slice(0, 10);
	const last = [...byDay.keys()].reduce(
		(max, day) => (day > max ? day : max),
		today,
	);
	const end = Date.parse(`${last}T00:00:00Z`);
	return Array.from({ length: WINDOW_DAYS }, (_, index) => {
		const day = new Date(end - (WINDOW_DAYS - 1 - index) * DAY_MS)
			.toISOString()
			.slice(0, 10);
		return { day, micros: byDay.get(day) ?? 0 };
	});
}

function SpendBar({ point, max }: { point: DayPoint; max: number }) {
	const height = max > 0 ? (point.micros / max) * 100 : 0;
	return (
		<Tooltip>
			<TooltipTrigger asChild>
				<span className="group flex h-full min-w-0 flex-1 items-end">
					<span
						className={cn(
							"block w-full rounded-t-[3px] bg-primary/55 transition-colors group-hover:bg-primary",
							point.micros > 0 && "min-h-[2px]",
						)}
						style={{ height: `${height}%` }}
					/>
				</span>
			</TooltipTrigger>
			<TooltipContent side="top" className="text-xs">
				<span className="font-medium tabular-nums">
					{formatCost(point.micros)}
				</span>
				<span className="ml-1.5 opacity-80">{formatDayKey(point.day)}</span>
			</TooltipContent>
		</Tooltip>
	);
}

function DailySpend({ daily }: { daily: GovCost["daily"] }) {
	const { t } = useTranslation("admin");
	const points = useMemo(() => fillWindow(daily), [daily]);
	const stats = useMemo(() => {
		const values = points.map((point) => point.micros);
		return {
			max: Math.max(0, ...values),
			min: values.length > 0 ? Math.min(...values) : 0,
			total: values.reduce((sum, value) => sum + value, 0),
		};
	}, [points]);
	const first = points[0]?.day;
	const last = points[points.length - 1]?.day;

	return (
		<SectionCard
			id="gov-cost-daily"
			title={t("govCostPerDay", "Spend per day")}
			note={t("govCostLast30", "last 30 days")}
		>
			{stats.total === 0 ? (
				<EmptyNote>
					{t("govCostNoSpend", "No AI spend in the last 30 days.")}
				</EmptyNote>
			) : (
				<div className="border-t border-border/60 px-5 pb-4 pt-3">
					<div className="mb-2 text-xs text-muted-foreground tabular-nums">
						{t("govCostPeak", "peak {{value}} a day", {
							value: formatCost(stats.max),
						})}
					</div>
					<div
						role="img"
						aria-label={t(
							"govCostChartLabel",
							"Daily AI spend over the last 30 days: between {{min}} and {{max}} a day, {{total}} in total.",
							{
								min: formatCost(stats.min),
								max: formatCost(stats.max),
								total: formatCost(stats.total),
							},
						)}
						className="flex h-24 items-end gap-[2px] border-b border-border"
					>
						{points.map((point) => (
							<SpendBar key={point.day} point={point} max={stats.max} />
						))}
					</div>
					<div
						aria-hidden="true"
						className="mt-1.5 flex justify-between text-xs text-muted-foreground"
					>
						<span>{formatDayKey(first)}</span>
						<span>{formatDayKey(last)}</span>
					</div>
				</div>
			)}
		</SectionCard>
	);
}

function SpendTable({
	id,
	title,
	nameLabel,
	empty,
	rows,
}: {
	id: string;
	title: string;
	nameLabel: string;
	empty: string;
	rows: GovSpendRow[];
}) {
	const { t } = useTranslation("admin");
	const sorted = useMemo(
		() => [...rows].sort((a, b) => b.micros - a.micros),
		[rows],
	);
	return (
		<SectionCard id={id} title={title}>
			{sorted.length === 0 ? (
				<EmptyNote>{empty}</EmptyNote>
			) : (
				<ProjectTable
					minWidth="min-w-[480px]"
					columns={[
						{ key: "name", label: nameLabel },
						{ key: "calls", label: t("govColCalls", "Calls"), numeric: true },
						{
							key: "tokens",
							label: t("govColTokens", "Tokens"),
							numeric: true,
						},
						{
							key: "spend",
							label: t("govCostColSpend", "Spend"),
							numeric: true,
						},
					]}
				>
					{sorted.map((row) => (
						<TableRow key={row.id}>
							<TableCell className={cn(TD_CLASS, "font-medium")}>
								{row.name ?? row.id}
							</TableCell>
							<TableCell className={TD_NUM_CLASS}>
								{formatCount(row.calls)}
							</TableCell>
							<TableCell className={TD_NUM_CLASS}>
								{formatCompactCount(row.tokens)}
							</TableCell>
							<TableCell className={TD_NUM_CLASS}>
								{formatCost(row.micros)}
							</TableCell>
						</TableRow>
					))}
				</ProjectTable>
			)}
		</SectionCard>
	);
}

function budgetTone(percent: number | null): StatDetailTone {
	if (percent === null) return "muted";
	if (percent > 100) return "critical";
	if (percent >= 80) return "warning";
	return "good";
}

function CostStats({ cost }: { cost: GovCost }) {
	const { t } = useTranslation("admin");
	const { budget } = cost;
	const percent = percentOf(budget.usedMicros, budget.limitMicros);
	const failedShare =
		cost.runs30d > 0 ? (cost.failedRuns30d / cost.runs30d) * 100 : 0;
	return (
		<StatGrid min={200}>
			<StatCard
				label={t("govFactSpend", "Spend · 30 d")}
				value={formatCost(cost.aiSpend30dMicros)}
				detail={t("govCostSpendDetail", "on AI model calls")}
			/>
			<StatCard
				label={t("govCostBudget", "Budget")}
				value={percent === null ? t("govCostNoBudget", "None") : `${percent}%`}
				detail={
					budget.limitMicros === null
						? t("govCostNoBudgetDetail", "no monthly limit is set")
						: t(
								"govCostBudgetDetail",
								"{{used}} of {{limit}} · period ends {{date}}",
								{
									used: formatCost(budget.usedMicros),
									limit: formatCost(budget.limitMicros),
									date: formatDate(budget.periodEnd),
								},
							)
				}
				detailTone={budgetTone(percent)}
			/>
			<StatCard
				label={t("govCostRuns", "Runs · 30 d")}
				value={formatCount(cost.runs30d)}
				detail={
					cost.runs30d === 0
						? t("govCostNoRuns", "no runs")
						: t("govCostFailed", "{{percent}}% failed", {
								percent: PERCENT_FORMAT.format(failedShare),
							})
				}
				detailTone={failedShare >= 5 ? "warning" : "muted"}
			/>
		</StatGrid>
	);
}

export function ProjectCostTab({ cost }: { cost: GovCost }) {
	const { t } = useTranslation("admin");
	return (
		<div className="flex flex-col gap-6">
			<CostStats cost={cost} />
			<DailySpend daily={cost.daily} />
			<SpendTable
				id="gov-cost-person"
				title={t("govCostByPerson", "By person")}
				nameLabel={t("govColWho", "Who")}
				empty={t(
					"govCostByPersonEmpty",
					"Nobody used AI in this project in the last 30 days.",
				)}
				rows={cost.byPerson}
			/>
			<SpendTable
				id="gov-cost-model"
				title={t("govCostByModel", "By model")}
				nameLabel={t("govColModel", "Model")}
				empty={t(
					"govCostByModelEmpty",
					"No model was called in the last 30 days.",
				)}
				rows={cost.byModel}
			/>
		</div>
	);
}
