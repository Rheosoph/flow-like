"use client";

import { useTranslation } from "@flow-like/locales";
import { ChevronRight } from "lucide-react";
import { useState } from "react";
import { visibleProgress } from "../../lib/guide/guide-model";
import { GUIDE_TOURS } from "../../lib/guide/guide-tours";
import { cn } from "../../lib/utils";
import { useGuideStore } from "../../state/guide-state";
import { GuideCard } from "../guide/guide-card";
import { useGuideDockSlot } from "../guide/guide-dock";
import { SidebarMenu, SidebarMenuButton, SidebarMenuItem } from "../ui/sidebar";

const RING_RADIUS = 7;
const RING_LENGTH = 2 * Math.PI * RING_RADIUS;

function ProgressRing({ done }: Readonly<{ done: number }>) {
	return (
		<svg
			viewBox="0 0 18 18"
			className="size-[18px] shrink-0"
			aria-hidden="true"
		>
			<circle
				cx="9"
				cy="9"
				r={RING_RADIUS}
				fill="none"
				strokeWidth="2.4"
				className="stroke-sidebar-foreground/20"
			/>
			<circle
				cx="9"
				cy="9"
				r={RING_RADIUS}
				fill="none"
				strokeWidth="2.4"
				strokeLinecap="round"
				strokeDasharray={`${RING_LENGTH * done} ${RING_LENGTH}`}
				transform="rotate(-90 9 9)"
				className="stroke-primary transition-[stroke-dasharray] duration-300"
			/>
		</svg>
	);
}

/**
 * The running tour as one quiet row above the account: its name and how far along it is. The
 * step's card opens above it on every new step and folds away again from the row.
 */
export function GuideRow() {
	const { t } = useTranslation("nav");
	const { t: guide } = useTranslation("guide");
	const visible = useGuideDockSlot();
	const run = useGuideStore((state) => state.run);
	const finished = useGuideStore((state) => state.finished);
	const step = run ? `${run.tour}:${run.step}` : null;
	const [closedAt, setClosedAt] = useState<string | null>(null);

	if (!visible) return null;
	if (!run) {
		return finished ? (
			<div className="px-1">
				<GuideCard variant="dock" />
			</div>
		) : null;
	}

	const open = closedAt !== step;
	const { index, total } = visibleProgress(GUIDE_TOURS[run.tour], run);
	const title =
		run.tour === "build"
			? t("shell.guideBuild", "Build your first flow")
			: t("shell.guideUse", "Get to know Flow-Like");
	return (
		<div className="flex flex-col gap-1.5">
			{open && (
				<div className="px-1">
					<GuideCard variant="dock" onMinimize={() => setClosedAt(step)} />
				</div>
			)}
			<SidebarMenu>
				<SidebarMenuItem>
					<SidebarMenuButton
						aria-expanded={open}
						onClick={() => setClosedAt(open ? step : null)}
						className="h-11 rounded-xl border-sidebar-border text-sidebar-foreground"
					>
						<ProgressRing done={total > 0 ? (index - 1) / total : 0} />
						<span className="flex min-w-0 flex-1 items-baseline gap-1 text-[13px]">
							<span className="truncate">{title}</span>
							<span className="shrink-0 text-sidebar-foreground/60">
								·{" "}
								{guide("card.progress", "{{index}} of {{total}}", {
									index,
									total,
								})}
							</span>
						</span>
						<ChevronRight
							aria-hidden
							className={cn(
								"text-sidebar-foreground/60 transition-transform",
								open && "-rotate-90",
							)}
						/>
					</SidebarMenuButton>
				</SidebarMenuItem>
			</SidebarMenu>
		</div>
	);
}
