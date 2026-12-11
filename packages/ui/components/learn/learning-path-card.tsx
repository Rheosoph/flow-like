"use client";
import { useTranslation } from "@flow-like/locales";
import { ArrowRight, Check } from "lucide-react";
import type { CourseListItem, LearningPath } from "../../lib/learn/types";
import { cn } from "../../lib/utils";

interface LearningPathCardProps {
	readonly path: LearningPath;
	readonly progressByCourseId?: Record<string, number>;
	readonly onSelectCourse?: (course: CourseListItem) => void;
}

export function LearningPathCard({
	path,
	progressByCourseId = {},
	onSelectCourse,
}: LearningPathCardProps) {
	const { t } = useTranslation();
	const ordered = [...path.steps].sort((a, b) => a.position - b.position);
	const isComplete = (courseId: string) =>
		(progressByCourseId[courseId] ?? 0) >= 1;
	const next = ordered.find((step) => !isComplete(step.course_id));
	const totalCompleted = ordered.filter((step) =>
		isComplete(step.course_id),
	).length;

	return (
		<article className="rounded-xl border border-border/70 bg-card p-4 md:p-5">
			<header className="flex flex-wrap items-baseline gap-3">
				<h3 className="text-base font-semibold tracking-tight">{path.title}</h3>
				<span className="ml-auto font-mono text-[10px] uppercase tracking-wider tabular-nums text-muted-foreground">
					{t("valOfValComplete", "{{done}} / {{total}} complete", {
						done: totalCompleted,
						total: ordered.length,
					})}
				</span>
			</header>
			<p className="mt-1 text-xs text-muted-foreground">
				{t(
					"followSuggestedOrderOrOpenAnyCourse",
					"Follow the suggested order, or open a course you are ready for.",
				)}
			</p>
			{path.description && (
				<details className="mt-3 text-sm">
					<summary className="w-fit cursor-pointer font-medium text-primary">
						{t(
							"aboutThisLearningPath",
							"About this path and its prerequisites",
						)}
					</summary>
					<p className="mt-2 max-w-prose whitespace-pre-wrap leading-relaxed text-muted-foreground">
						{path.description}
					</p>
				</details>
			)}
			<ol className="mt-4 grid gap-2 sm:grid-cols-2">
				{ordered.map((step, index) => {
					const complete = isComplete(step.course_id);
					const started = (progressByCourseId[step.course_id] ?? 0) > 0;
					const isNext = step === next;
					const course = step.course;
					return (
						<li key={step.course_id}>
							<button
								type="button"
								disabled={!course || !onSelectCourse}
								onClick={() => course && onSelectCourse?.(course)}
								className={cn(
									"flex h-full w-full items-start gap-3 rounded-lg border p-3 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50",
									isNext
										? "border-primary/60 bg-primary/5"
										: "border-border/60 hover:bg-muted/40",
								)}
							>
								<span className="mt-0.5 grid size-6 shrink-0 place-items-center rounded-full border border-border text-xs text-muted-foreground">
									{complete ? (
										<Check className="size-3.5 text-emerald-600 dark:text-emerald-400" />
									) : (
										index + 1
									)}
								</span>
								<span className="flex min-w-0 flex-1 flex-col gap-1">
									<span className="text-sm font-semibold leading-snug">
										{course?.name ??
											t("courseUnavailable", "Course unavailable")}
									</span>
									<span className="flex flex-wrap gap-x-3 gap-y-1 text-xs text-muted-foreground">
										<span>
											{complete
												? t("complete", "Complete")
												: started
													? t("inProgress", "In progress")
													: isNext
														? t("recommendedNext", "Recommended next")
														: t("notStarted", "Not started")}
										</span>
										{course?.estimated_minutes ? (
											<span>
												{t("valMin", "{{val}} min", {
													val: course.estimated_minutes,
												})}
											</span>
										) : null}
									</span>
								</span>
								<ArrowRight className="mt-1 size-4 shrink-0 text-muted-foreground" />
							</button>
						</li>
					);
				})}
			</ol>
		</article>
	);
}
