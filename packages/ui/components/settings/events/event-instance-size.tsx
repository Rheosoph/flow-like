"use client";

import { useTranslation } from "@flow-like/locales";
import { useMemo } from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import type { IEvent } from "../../../lib/schema/flow/event";
import type { IHub } from "../../../lib/schema/hub/hub";
import { useBackend } from "../../../state/backend-state";
import type { ITierInfo } from "../../../state/backend-state/user-state";
import { openUpgradeDialog } from "../../../state/upgrade-dialog-state";
import { formatMemory } from "../../flow/logs/instance-info";
import { useInstanceLabels } from "../../flow/logs/instance-labels";
import {
	Label,
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../../ui";

export interface IExecutionTier {
	id: string;
	memory_mb: number;
}

const AUTOMATIC = "automatic";

export function hubExecutionTiers(hub?: IHub): IExecutionTier[] {
	const tiers = (hub as { execution_tiers?: IExecutionTier[] } | undefined)
		?.execution_tiers;
	return Array.isArray(tiers) ? tiers : [];
}

export function planTierRank(
	tiers: readonly IExecutionTier[],
	planTierId: string | undefined,
): number {
	if (!planTierId) return tiers.length - 1;
	const index = tiers.findIndex((tier) => tier.id === planTierId);
	return index < 0 ? tiers.length - 1 : index;
}

/** Smallest plan whose cap covers the tier at `rank`. */
export function planCoveringTier(
	plans: Record<string, ITierInfo> | undefined,
	tiers: readonly IExecutionTier[],
	rank: number,
): string | undefined {
	let best: { name: string; rank: number } | undefined;
	for (const [name, plan] of Object.entries(plans ?? {})) {
		const planRank = planTierRank(tiers, plan.execution_tier);
		if (planRank < rank) continue;
		if (!best || planRank < best.rank) best = { name, rank: planRank };
	}
	return best?.name;
}

export function EventInstanceSize({
	event,
	hub,
	canWrite,
	onChange,
}: Readonly<{
	event: IEvent;
	hub?: IHub;
	canWrite: boolean;
	onChange: (tier: string | null) => void;
}>) {
	const { t } = useTranslation("settings");
	const { tierLabel } = useInstanceLabels();
	const backend = useBackend();
	const pricing = useInvoke(
		backend.userState.getPricing,
		backend.userState,
		[],
	);
	const tiers = useMemo(() => hubExecutionTiers(hub), [hub]);
	const plans = pricing.data?.tiers;
	const planName = (pricing.data?.current_tier ?? "").toUpperCase();
	const cap = planTierRank(tiers, plans?.[planName]?.execution_tier);

	if (tiers.length === 0) return null;
	const hint = t(
		"instanceSizeHint",
		"Automatic starts small, learns from memory use and moves up or down.",
	);
	const current = event.execution_tier ?? AUTOMATIC;

	return (
		<div className="flex shrink-0 items-center gap-2" title={hint}>
			<Label className="text-xs text-muted-foreground">
				{t("instanceSize", "Instance size")}
			</Label>
			<Select
				value={current}
				onValueChange={(value) => onChange(value === AUTOMATIC ? null : value)}
				disabled={!canWrite}
			>
				<SelectTrigger size="sm" className="w-36 text-xs" aria-label={hint}>
					<SelectValue />
				</SelectTrigger>
				<SelectContent>
					<SelectItem value={AUTOMATIC}>
						{t("instanceSizeAutomatic", "Automatic")}
					</SelectItem>
					{tiers.map((tier, rank) => {
						const locked = rank > cap;
						return (
							<SelectItem
								key={tier.id}
								value={tier.id}
								disabled={locked}
								data-tier-locked={locked || undefined}
							>
								{tierLabel(tier.id)} · {formatMemory(tier.memory_mb)}
							</SelectItem>
						);
					})}
				</SelectContent>
			</Select>
			{cap < tiers.length - 1 && (
				<button
					type="button"
					className="shrink-0 text-xs text-muted-foreground underline underline-offset-2 hover:text-foreground"
					onClick={() =>
						openUpgradeDialog({
							reason: "generic",
							message: t(
								"instanceSizeUpgradeMessage",
								"Larger instance sizes need a higher plan.",
							),
							requiredTier: planCoveringTier(plans, tiers, cap + 1),
						})
					}
				>
					{t("instanceSizeUpgrade", "Upgrade")}
				</button>
			)}
		</div>
	);
}
