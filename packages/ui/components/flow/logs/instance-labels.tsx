"use client";

import { useTranslation } from "@flow-like/locales";
import { AlertTriangleIcon, ServerIcon } from "lucide-react";
import { useCallback } from "react";
import type {
	IRunInstance,
	IRunTierChange,
} from "../../../lib/schema/flow/log-metadata";
import { cn } from "../../../lib/utils";
import { Badge } from "../../ui/badge";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../ui/tooltip";
import {
	DEFAULT_STEP_DOWN_RUNS,
	capitalize,
	formatMemory,
	hasInstanceInfo,
	roundUpMemory,
	shortRunId,
} from "./instance-info";

export function useInstanceLabels() {
	const { t } = useTranslation("flow");

	const tierLabel = useCallback(
		(id: string): string => {
			switch (id) {
				case "micro":
					return t("instanceTierMicro", "Micro");
				case "small":
					return t("instanceTierSmall", "Small");
				case "medium":
					return t("instanceTierMedium", "Medium");
				case "max":
					return t("instanceTierMax", "Max");
				default:
					return capitalize(id);
			}
		},
		[t],
	);

	const hostLabel = useCallback(
		(id: string): string => {
			switch (id) {
				case "aws-lambda-arm64":
					return t("instanceHostAwsLambdaArm64", "AWS Lambda (arm64)");
				case "aws-lambda":
					return t("instanceHostAwsLambda", "AWS Lambda");
				case "kubernetes":
					return t("instanceHostKubernetes", "Kubernetes");
				case "azure":
					return t("instanceHostAzure", "Azure");
				case "gcp":
					return t("instanceHostGcp", "Google Cloud");
				case "docker":
					return t("instanceHostDocker", "Docker");
				case "desktop":
					return t("instanceHostDesktop", "Desktop");
				default:
					return id;
			}
		},
		[t],
	);

	const instanceLine = useCallback(
		(instance: IRunInstance): string => {
			const parts: string[] = [];
			if (instance.tier) parts.push(tierLabel(instance.tier));
			if (instance.memory_mb != null) {
				parts.push(formatMemory(instance.memory_mb));
			}
			if (instance.host) parts.push(hostLabel(instance.host));
			const summary = parts.join(" · ");
			if (instance.peak_mb != null) {
				return t("instanceLinePeak", "Instance: {{summary}}, peak {{peak}}", {
					summary,
					peak: formatMemory(instance.peak_mb),
				});
			}
			return t("instanceLine", "Instance: {{summary}}", { summary });
		},
		[t, tierLabel, hostLabel],
	);

	const changeLine = useCallback(
		(change: IRunTierChange): string => {
			const from = tierLabel(change.from);
			const to = tierLabel(change.to);
			switch (change.kind) {
				case "oom_retry":
					return t(
						"instanceChangeOomRetry",
						"Ran out of memory on {{from}}, retried on {{to}}; next runs use {{to}}",
						{ from, to },
					);
				case "learned_up":
					return t(
						"instanceChangeLearnedUp",
						"Used nearly all memory on {{from}}; next runs use {{to}}",
						{ from, to },
					);
				case "step_down": {
					const runs = change.runs ?? DEFAULT_STEP_DOWN_RUNS;
					if (change.peak_mb == null) {
						return t(
							"instanceChangeStepDownNoPeak",
							"Next runs use {{to}} (memory use stayed low in the last {{runs}} runs)",
							{ to, runs },
						);
					}
					return t(
						"instanceChangeStepDown",
						"Next runs use {{to}} (used under {{peak}} in the last {{runs}} runs)",
						{ to, runs, peak: formatMemory(roundUpMemory(change.peak_mb)) },
					);
				}
				case "step_up_slow":
					return t(
						"instanceChangeStepUpSlow",
						"Runs got much slower on {{from}}; next runs use {{to}} again",
						{ from, to },
					);
				default:
					return "";
			}
		},
		[t, tierLabel],
	);

	const retryLine = useCallback(
		(runId: string): string =>
			t("instanceRetryOf", "Retry of run {{run}} after it ran out of memory", {
				run: shortRunId(runId),
			}),
		[t],
	);

	return { tierLabel, hostLabel, instanceLine, changeLine, retryLine };
}

export function InstanceSummary({
	instance,
	onOpenRun,
	className,
}: Readonly<{
	instance?: IRunInstance | null;
	onOpenRun?: (runId: string) => void;
	className?: string;
}>) {
	const labels = useInstanceLabels();
	const { t } = useTranslation("flow");
	if (!hasInstanceInfo(instance)) return null;
	const change = instance.change;
	const retryId = change?.retry_run_id;

	return (
		<section
			aria-label={t("instanceSection", "Instance")}
			className={cn(
				"shrink-0 space-y-0.5 border-b px-3 py-1 text-xs text-muted-foreground",
				className,
			)}
		>
			<p className="flex min-w-0 items-center gap-1.5">
				<ServerIcon aria-hidden className="size-3 shrink-0" />
				<span className="truncate">{labels.instanceLine(instance)}</span>
				{instance.memory_exhausted ? (
					<span className="shrink-0 font-medium text-destructive">
						{t("instanceMemoryExhausted", "Out of memory")}
					</span>
				) : null}
			</p>
			{instance.retry_of ? (
				<p className="truncate">{labels.retryLine(instance.retry_of)}</p>
			) : null}
			{change ? (
				<p className="flex min-w-0 items-center gap-2">
					<span className="truncate">{labels.changeLine(change)}</span>
					{retryId && onOpenRun ? (
						<button
							type="button"
							className="shrink-0 underline underline-offset-2 hover:text-foreground"
							onClick={() => onOpenRun(retryId)}
						>
							{t("instanceOpenRetry", "Open retry run")}
						</button>
					) : null}
				</p>
			) : null}
		</section>
	);
}

export function InstanceChip({
	instance,
	className,
}: Readonly<{ instance?: IRunInstance | null; className?: string }>) {
	const labels = useInstanceLabels();
	if (!instance?.tier) return null;
	const exhausted = instance.memory_exhausted === true;

	return (
		<Tooltip>
			<TooltipTrigger asChild>
				<Badge
					variant="outline"
					className={cn(
						"h-4 shrink-0 gap-1 px-1.5 text-xs font-normal",
						exhausted && "border-destructive/50 text-destructive",
						className,
					)}
				>
					{exhausted ? (
						<AlertTriangleIcon aria-hidden className="size-2.5" />
					) : null}
					{labels.tierLabel(instance.tier)}
				</Badge>
			</TooltipTrigger>
			<TooltipContent>{labels.instanceLine(instance)}</TooltipContent>
		</Tooltip>
	);
}
