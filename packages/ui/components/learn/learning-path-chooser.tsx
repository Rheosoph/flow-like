"use client";
import { useTranslation } from "@flow-like/locales";
import { ChevronDown } from "lucide-react";
import { useId, useState } from "react";
import type { CourseListItem, LearningPath } from "../../lib/learn/types";
import { cn } from "../../lib/utils";
import { LearningPathCard } from "./learning-path-card";

interface LearningPathChooserProps {
	readonly paths: ReadonlyArray<LearningPath>;
	readonly progressByCourseId?: Record<string, number>;
	readonly onSelectCourse?: (course: CourseListItem) => void;
}

export function LearningPathChooser({
	paths,
	progressByCourseId = {},
	onSelectCourse,
}: LearningPathChooserProps) {
	const { t } = useTranslation();
	const panelId = useId();
	const [selectedId, setSelectedId] = useState<string | null>(null);
	const ordered = paths
		.filter((path) => path.is_published)
		.sort((a, b) => a.position - b.position);
	const foundation = ordered.find((path) => path.id === "path-first-workflow");
	const goals = ordered.filter((path) => path !== foundation);
	const selected = ordered.find((path) => path.id === selectedId);

	const renderChoice = (path: LearningPath) => {
		const expanded = path.id === selected?.id;
		const remainingMinutes = path.steps.reduce(
			(sum, step) =>
				sum +
				((progressByCourseId[step.course_id] ?? 0) >= 1
					? 0
					: (step.course?.estimated_minutes ?? 0)),
			0,
		);
		return (
			<button
				key={path.id}
				type="button"
				aria-expanded={expanded}
				aria-controls={panelId}
				onClick={() => setSelectedId(expanded ? null : path.id)}
				className={cn(
					"flex h-full w-full items-start gap-3 rounded-xl border p-4 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
					expanded
						? "border-primary/60 bg-primary/5"
						: "border-border/70 bg-card hover:bg-muted/40",
				)}
			>
				<span className="flex flex-1 flex-col gap-1.5">
					<span className="text-sm font-semibold">{path.title}</span>
					<span className="text-xs text-muted-foreground">
						{t(
							"pathCourseCountAndTime",
							"{{count}} courses · {{minutes}} min remaining",
							{ count: path.steps.length, minutes: remainingMinutes },
						)}
					</span>
				</span>
				<ChevronDown
					className={cn(
						"mt-0.5 size-4 shrink-0 text-muted-foreground transition-transform",
						expanded && "rotate-180",
					)}
				/>
			</button>
		);
	};

	return (
		<section className="flex flex-col gap-4">
			{foundation && (
				<div className="space-y-2">
					<h2 className="text-sm font-semibold tracking-tight">
						{t("startHere", "Start here")}
					</h2>
					{renderChoice(foundation)}
				</div>
			)}
			{goals.length > 0 && (
				<div className="space-y-2">
					<h2 className="text-sm font-semibold tracking-tight">
						{t("chooseYourLearningGoal", "Choose what you want to build")}
					</h2>
					<p className="text-xs text-muted-foreground">
						{t(
							"openOneLearningPath",
							"Start with the foundation if you are new. Then open a path to see its courses.",
						)}
					</p>
					<div className="grid gap-3 md:grid-cols-3">
						{goals.map(renderChoice)}
					</div>
				</div>
			)}
			<div id={panelId} hidden={!selected}>
				{selected && (
					<LearningPathCard
						key={selected.id}
						path={selected}
						progressByCourseId={progressByCourseId}
						onSelectCourse={onSelectCourse}
					/>
				)}
			</div>
		</section>
	);
}
