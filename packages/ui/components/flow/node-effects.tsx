"use client";

import { useTranslation } from "@flow-like/locales";
import {
	BrainCircuitIcon,
	CodeIcon,
	DatabaseIcon,
	GlobeIcon,
	KeyRoundIcon,
	type LucideIcon,
	MousePointerClickIcon,
	PencilLineIcon,
	PlugIcon,
	SendIcon,
	ShieldQuestionIcon,
	UserCheckIcon,
	VenetianMaskIcon,
} from "lucide-react";
import { memo } from "react";
import { type INodeEffect, NODE_EFFECTS } from "../../lib/board-assessment";
import { effectLabel } from "../../lib/board-assessment-view";
import { cn } from "../../lib/utils";

export const EFFECT_ICONS: Record<INodeEffect, LucideIcon> = {
	model_call: BrainCircuitIcon,
	network_egress: GlobeIcon,
	sends_message: SendIcon,
	untrusted_input: ShieldQuestionIcon,
	reads_data: DatabaseIcon,
	writes_data: PencilLineIcon,
	executes_code: CodeIcon,
	controls_system: MousePointerClickIcon,
	uses_credentials: KeyRoundIcon,
	external_tools: PlugIcon,
	masks_personal_data: VenetianMaskIcon,
	human_approval: UserCheckIcon,
};

/** Safeguards read differently from risks, so they get their own tone. */
const SAFEGUARDS = new Set<INodeEffect>([
	"masks_personal_data",
	"human_approval",
]);

/** Known effects in contract order; unknown strings from a newer catalog are dropped. */
export function orderedEffects(
	effects: readonly string[] | null | undefined,
): INodeEffect[] {
	if (!effects?.length) return [];
	const present = new Set(effects);
	return NODE_EFFECTS.filter((effect) => present.has(effect));
}

export const NodeEffectChip = memo(function NodeEffectChip({
	effect,
	className,
}: Readonly<{ effect: INodeEffect; className?: string }>) {
	const { t } = useTranslation("flow");
	const Icon = EFFECT_ICONS[effect];
	return (
		<span
			className={cn(
				"inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] leading-none",
				SAFEGUARDS.has(effect)
					? "border-emerald-500/40 bg-emerald-500/5 text-emerald-700 dark:text-emerald-400"
					: "border-border/60 bg-muted/40 text-muted-foreground",
				className,
			)}
		>
			<Icon aria-hidden className="size-3 shrink-0" />
			{effectLabel(effect, t)}
		</span>
	);
});

/**
 * What a node declares it does outside the board, from `node.effects`. `null` means undeclared
 * (the server falls back to the category default), so it renders nothing; `showNone` states an
 * explicitly empty declaration as "No outside effects".
 */
export const NodeEffectChips = memo(function NodeEffectChips({
	effects,
	showNone = false,
	className,
}: Readonly<{
	effects: readonly string[] | null | undefined;
	showNone?: boolean;
	className?: string;
}>) {
	const { t } = useTranslation("flow");
	const known = orderedEffects(effects);
	if (known.length === 0) {
		if (!showNone || !Array.isArray(effects) || effects.length > 0) return null;
		return (
			<p className={cn("text-[11px] text-muted-foreground", className)}>
				{t("effectNone", "No outside effects")}
			</p>
		);
	}
	return (
		<div className={cn("flex flex-wrap gap-1", className)}>
			{known.map((effect) => (
				<NodeEffectChip key={effect} effect={effect} />
			))}
		</div>
	);
});
