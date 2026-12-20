"use client";

import { useTranslation } from "@flow-like/locales";
import { useEffect, useMemo, useRef } from "react";
import { cn } from "../../../lib/utils";
import type { BotEditorStep } from "./bot-editor-steps";

export function useBotStepLabels(): Record<BotEditorStep, string> {
	const { t } = useTranslation("bots");
	return useMemo(
		() => ({
			describe: t("editor.steps.describe"),
			look: t("editor.steps.look"),
			abilities: t("editor.steps.abilities"),
			brain: t("editor.steps.brain"),
			location: t("editor.steps.location"),
			safety: t("editor.steps.safety"),
			secrets: t("editor.steps.secrets"),
		}),
		[t],
	);
}

/** Numbered sections like the look studio's, with a dot on steps that still need something. */
export function BotStepNav({
	steps,
	current,
	flagged,
	onSelect,
}: Readonly<{
	steps: readonly BotEditorStep[];
	current: BotEditorStep;
	flagged: ReadonlySet<BotEditorStep>;
	onSelect: (step: BotEditorStep) => void;
}>) {
	const { t } = useTranslation("bots");
	const labels = useBotStepLabels();
	const nav = useRef<HTMLElement>(null);
	const scrolled = useRef(false);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a step reached with Next or Back slides its tab into view
	useEffect(() => {
		const strip = nav.current;
		const active = strip?.querySelector<HTMLElement>("[aria-current='step']");
		if (!strip || !active || strip.scrollWidth <= strip.clientWidth) return;
		strip.scrollTo?.({
			left: active.offsetLeft - (strip.clientWidth - active.offsetWidth) / 2,
			behavior: scrolled.current ? "smooth" : "instant",
		});
		scrolled.current = true;
	}, [current]);
	return (
		<nav
			ref={nav}
			aria-label={t("editor.stepsLabel")}
			className="relative flex gap-1 overflow-x-auto overscroll-x-contain rounded-xl border border-border bg-muted p-1 [scrollbar-width:none]"
		>
			{steps.map((step, index) => {
				const active = step === current;
				return (
					<button
						key={step}
						type="button"
						aria-current={active ? "step" : undefined}
						onClick={() => onSelect(step)}
						className={cn(
							"flex min-h-10 shrink-0 grow basis-0 items-center justify-center gap-2 rounded-lg px-2.5 text-[0.8125rem] font-medium whitespace-nowrap text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset sm:px-3",
							active && "bg-background text-foreground shadow-sm",
						)}
					>
						<span
							aria-hidden
							className={cn(
								"grid size-4.5 shrink-0 place-items-center rounded-full bg-border text-[0.625rem] tabular-nums",
								active && "bg-primary text-primary-foreground",
							)}
						>
							{index + 1}
						</span>
						{labels[step]}
						{flagged.has(step) && (
							<span
								className="size-1.5 shrink-0 rounded-full bg-warning-solid"
								title={t("editor.stepNeedsAttention")}
							>
								<span className="sr-only">
									{t("editor.stepNeedsAttention")}
								</span>
							</span>
						)}
					</button>
				);
			})}
		</nav>
	);
}
