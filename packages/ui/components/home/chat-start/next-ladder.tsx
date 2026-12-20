"use client";

import { useTranslation } from "@flow-like/locales";
import { Check, ChevronRight } from "lucide-react";
import { usePathname } from "next/navigation";
import { useCallback, useEffect, useState } from "react";
import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";
import { useClientRouter } from "../../../lib/client-navigation";
import { type GuideTourId, currentStep } from "../../../lib/guide/guide-model";
import { GUIDE_TOURS } from "../../../lib/guide/guide-tours";
import { cn } from "../../../lib/utils";
import { useGuideStore } from "../../../state/guide-state";
import { PhoneSheet } from "../../app-shell/mobile/phone-sheet";
import { useGuideCopy } from "../../guide/guide-copy";
import { useGuideDockClaim } from "../../guide/guide-dock";
import { findGuideTarget } from "../../guide/guide-spotlight";
import { Button } from "../../ui/button";
import {
	type LadderStep,
	type LadderTry,
	ladderSteps,
	ladderTour,
	ladderTry,
} from "./next-ladder-model";

/** Hidden until the person starts a tour again, from Learn or the menu. */
const useLadderHidden = create<{
	hidden: boolean;
	setHidden: (hidden: boolean) => void;
}>()(
	persist(
		(set) => ({
			hidden: false,
			setHidden: (hidden) => set({ hidden }),
		}),
		{
			name: "flow-like.home.next-ladder",
			storage: createJSONStorage(() => localStorage),
		},
	),
);

const RING_RADIUS = 7;
const RING_LENGTH = 2 * Math.PI * RING_RADIUS;

export function useTourTitle(): (tour: GuideTourId) => string {
	const { t } = useTranslation("nav");
	return useCallback(
		(tour: GuideTourId) =>
			tour === "use"
				? t("shell.guideUse", "Get to know Flow-Like")
				: t("shell.guideBuild", "Build your first flow"),
		[t],
	);
}

function useRunTry() {
	const router = useClientRouter();
	const skip = useGuideStore((state) => state.skip);
	return useCallback(
		(action: LadderTry) => {
			switch (action.kind) {
				case "go":
					router.push(action.href);
					return;
				case "next":
					skip();
					return;
				case "click": {
					const element = findGuideTarget(action.target);
					if (element) element.click();
					else if (action.href) router.push(action.href);
					return;
				}
				case "focus":
					findGuideTarget(action.target)?.focus();
			}
		},
		[router, skip],
	);
}

function ProgressRing({
	done,
	total,
}: Readonly<{ done: number; total: number }>) {
	const filled = total > 0 ? done / total : 0;
	return (
		<svg
			aria-hidden="true"
			viewBox="0 0 18 18"
			className="size-4.5 shrink-0 -rotate-90"
		>
			<circle
				cx="9"
				cy="9"
				r={RING_RADIUS}
				fill="none"
				strokeWidth="2.25"
				className="stroke-primary/25"
			/>
			<circle
				cx="9"
				cy="9"
				r={RING_RADIUS}
				fill="none"
				strokeWidth="2.25"
				strokeLinecap="round"
				strokeDasharray={RING_LENGTH}
				strokeDashoffset={RING_LENGTH * (1 - filled)}
				className="stroke-primary"
			/>
		</svg>
	);
}

function StepMark({
	rung,
	number,
}: Readonly<{ rung: LadderStep["rung"]; number: number }>) {
	return (
		<span
			aria-hidden
			className={cn(
				"flex size-7 shrink-0 items-center justify-center rounded-full text-[13px] font-semibold",
				rung === "done" && "bg-primary text-primary-foreground",
				rung === "current" && "border-2 border-primary text-foreground",
				rung === "todo" && "border border-border text-muted-foreground",
			)}
		>
			{rung === "done" ? <Check className="size-3.5" /> : number}
		</span>
	);
}

function StepRow({
	entry,
	number,
	title,
	onTry,
}: Readonly<{
	entry: LadderStep;
	number: number;
	title: string;
	onTry?: () => void;
}>) {
	const { t } = useTranslation("nav");
	return (
		<li
			aria-current={entry.rung === "current" ? "step" : undefined}
			className={cn(
				"flex min-h-14 items-center gap-3 rounded-xl px-2.5 py-1.5",
				entry.rung === "current" && "bg-muted",
			)}
		>
			<StepMark rung={entry.rung} number={number} />
			<span
				className={cn(
					"min-w-0 flex-1 text-[15px] leading-snug",
					entry.rung === "current" ? "font-semibold" : "text-muted-foreground",
				)}
			>
				{title}
				{entry.rung === "done" && (
					<span className="sr-only"> {t("mobile.ladder.done", "Done")}</span>
				)}
			</span>
			{onTry && (
				<Button
					type="button"
					size="sm"
					onClick={onTry}
					className="h-11 shrink-0 rounded-full px-4.5 text-sm font-semibold"
				>
					{t("mobile.ladder.try", "Try")}
				</Button>
			)}
		</li>
	);
}

/**
 * The guide on a phone's Home: one line with the tour and how far the person got, and a sheet with
 * every step, a Try on the next one, and a way to hide it. Replaces the floating guide card there.
 */
export function GuideLine({ className }: Readonly<{ className?: string }>) {
	const { t } = useTranslation("nav");
	const copy = useGuideCopy();
	const tourTitle = useTourTitle();
	const pathname = usePathname() ?? "/";
	const run = useGuideStore((state) => state.run);
	const completed = useGuideStore((state) => state.completed);
	const role = useGuideStore((state) => state.role);
	const startTour = useGuideStore((state) => state.startTour);
	const endTour = useGuideStore((state) => state.endTour);
	const hidden = useLadderHidden((state) => state.hidden);
	const setHidden = useLadderHidden((state) => state.setHidden);
	const runTry = useRunTry();
	const [open, setOpen] = useState(false);

	useEffect(() => {
		if (run && hidden) setHidden(false);
	}, [run, hidden, setHidden]);

	const tourId = ladderTour({ run, completed, role });
	const shown = tourId !== null && (run !== null || !hidden);
	useGuideDockClaim(shown);
	if (!shown || !tourId) return null;

	const tour = GUIDE_TOURS[tourId];
	const running = run?.tour === tourId ? run : null;
	const steps = ladderSteps(tour, running);
	const done = steps.filter(({ rung }) => rung === "done").length;
	const title = tourTitle(tourId);
	const step = running ? currentStep(tour, running) : undefined;
	const action = step ? ladderTry(step, pathname) : null;
	const tryAt = running ? steps.findIndex(({ rung }) => rung === "current") : 0;
	const runStep = () => {
		setOpen(false);
		if (!running) startTour(tourId);
		else if (action) runTry(action);
	};
	const progress = t("mobile.ladder.progress", "{{done}} of {{total}} done", {
		done,
		total: steps.length,
	});

	return (
		<>
			<button
				type="button"
				aria-haspopup="dialog"
				onClick={() => setOpen(true)}
				className={cn(
					"mx-auto flex min-h-11 max-w-full items-center gap-2 rounded-full px-3.5 text-sm font-medium text-primary outline-none transition-colors hover:bg-primary/10 focus-visible:ring-2 focus-visible:ring-ring",
					className,
				)}
			>
				<ProgressRing done={done} total={steps.length} />
				<span className="truncate">
					{t("mobile.ladder.line", "{{tour}} · {{done}} of {{total}}", {
						tour: title,
						done,
						total: steps.length,
					})}
				</span>
				<ChevronRight aria-hidden className="size-3.5 shrink-0" />
			</button>
			<PhoneSheet
				open={open}
				onOpenChange={setOpen}
				title={title}
				description={progress}
				showTitle
			>
				<ol
					aria-label={t("mobile.ladder.label", "Your next step")}
					className="m-0 flex list-none flex-col gap-0.5 p-0"
				>
					{steps.map((entry, index) => (
						<StepRow
							key={entry.step.id}
							entry={entry}
							number={index + 1}
							title={copy.step(tourId, entry.step.id).title}
							onTry={
								index === tryAt && (!running || action) ? runStep : undefined
							}
						/>
					))}
				</ol>
				<Button
					type="button"
					variant="ghost"
					onClick={() => {
						setOpen(false);
						if (running) endTour();
						setHidden(true);
					}}
					className="mt-2 h-11 self-center rounded-full px-4 text-muted-foreground"
				>
					{t("mobile.ladder.hide", "Hide the guide")}
				</Button>
			</PhoneSheet>
		</>
	);
}
