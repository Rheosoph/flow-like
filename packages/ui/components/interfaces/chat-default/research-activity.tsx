"use client";

import { Trans, useTranslation } from "@flow-like/locales";
import ArrowUpRight from "lucide-react/dist/esm/icons/arrow-up-right.js";
import Check from "lucide-react/dist/esm/icons/check.js";
import CircleMinus from "lucide-react/dist/esm/icons/circle-minus.js";
import Globe from "lucide-react/dist/esm/icons/globe.js";
import { useLayoutEffect, useRef, useState } from "react";
import { cn } from "../../../lib/utils";
import { DotList, RailRow, StepNode } from "./activity-rail";
import type { IPlanStep, PlanStepStatus } from "./chat-db";
import { type ActivitySource, WebsiteIcon, siteKey } from "./tool-activity";

/**
 * The trail renders inside the chat transcript, so it never scrolls on its own: a nested scroller
 * swallows the wheel and touch gestures meant for the conversation. Long lists fold instead.
 */
const QUERY_PREVIEW_COUNT = 4;
const SOURCE_PREVIEW_COUNT = 4;

const TEXT_BUTTON_CLASS =
	"rounded text-xs text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40";

const SEARCH_TOOLS = new Set(["internet_search", "web_search", "websearch"]);
const READ_TOOLS = new Set([
	"open_url",
	"web_fetch",
	"webfetch",
	"fetch_url",
	"http_request",
]);

function toolKey(step: IPlanStep) {
	return (
		(step.toolName ?? "")
			.split(/__|[./]/)
			.at(-1)
			?.toLowerCase() ?? ""
	);
}

/** Keep catalog lookups and HTTP writes in their own activity rows. */
export function getResearchSteps(steps: IPlanStep[]): IPlanStep[] {
	const hasResearch = steps.some((step) => {
		const key = toolKey(step);
		return key === "research_agent" || SEARCH_TOOLS.has(key);
	});
	if (!hasResearch) return [];
	return steps.filter((step) => {
		const key = toolKey(step);
		if (
			key === "research_agent" ||
			key === "archive_lookup" ||
			SEARCH_TOOLS.has(key)
		)
			return true;
		if (!READ_TOOLS.has(key)) return false;
		return (
			key !== "http_request" ||
			(step.detail?.kind === "tool_activity" &&
				["GET", "HEAD"].includes(step.detail.method ?? ""))
		);
	});
}

type SourceState =
	| "found"
	| "reading"
	| "checking"
	| "read"
	| "checked"
	| "unavailable"
	| "queued";
interface ResearchSource extends ActivitySource {
	state: SourceState;
}

function collectResearch(steps: IPlanStep[]) {
	const sources = new Map<string, ResearchSource>();
	const queries: { id: string; text: string; status: PlanStepStatus }[] = [];
	for (const step of steps) {
		if (step.detail?.kind !== "tool_activity") continue;
		const detail = step.detail;
		const key = toolKey(step);
		if (SEARCH_TOOLS.has(key)) {
			const texts = detail.queries?.length
				? detail.queries
				: detail.query
					? [detail.query]
					: [];
			for (const [index, text] of texts.entries()) {
				queries.push({ id: `${step.id}:${index}`, text, status: step.status });
			}
		}
		const reading = READ_TOOLS.has(key);
		const archive = key === "archive_lookup";
		const state: SourceState =
			!reading && !archive
				? "found"
				: step.status === "progress"
					? archive
						? "checking"
						: "reading"
					: step.status === "failed"
						? "unavailable"
						: step.status === "planned"
							? "queued"
							: archive || detail.method === "HEAD"
								? "checked"
								: "read";
		for (const source of detail.sources ?? []) {
			const previous = sources.get(source.url);
			sources.set(source.url, {
				...previous,
				...source,
				title: source.title ?? previous?.title,
				linkable: previous?.linkable === false ? false : source.linkable,
				// A later search may rediscover a page we have already opened.
				state: state === "found" && previous ? previous.state : state,
			});
		}
	}
	return { queries, sources: [...sources.values()] };
}

function SourceCard({ source }: { source: ResearchSource }) {
	const { t } = useTranslation("chat");
	const sourceLabels: Record<SourceState, string> = {
		found: t("research.state.found", "Found"),
		reading: t("research.state.reading", "Reading"),
		checking: t("research.state.checking", "Checking"),
		read: t("research.state.read", "Read"),
		checked: t("research.state.checked", "Checked"),
		unavailable: t("research.state.unavailable", "Unavailable"),
		queued: t("research.state.queued", "Queued"),
	};
	const pending = source.state === "reading" || source.state === "checking";
	const className = cn(
		"group/source flex min-w-0 items-start gap-2 rounded-md py-0.5 text-[12.5px] leading-5 transition-colors",
		source.state === "unavailable" && "opacity-60",
		source.linkable !== false &&
			"hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40",
	);
	const content = (
		<>
			<span className="flex h-5 shrink-0 items-center">
				<WebsiteIcon source={source} className="size-3.5" />
			</span>
			<span className="min-w-0 flex-1">
				<span className="flex min-w-0 items-center gap-1.5">
					<span className="min-w-0 truncate text-foreground/80">
						{source.hostname.replace(/^www\./, "")}
					</span>
					<span
						className={cn(
							"flex shrink-0 items-center gap-1 text-xs",
							pending ? "text-primary" : "text-muted-foreground/70",
						)}
					>
						{pending && (
							<span
								className="size-1.5 rounded-full bg-primary motion-safe:animate-pulse-soft"
								aria-hidden="true"
							/>
						)}
						{sourceLabels[source.state]}
					</span>
					{source.linkable !== false && (
						<ArrowUpRight
							className="size-3 shrink-0 text-muted-foreground opacity-0 transition-opacity group-hover/source:opacity-70"
							aria-hidden="true"
						/>
					)}
				</span>
				<span className="block truncate text-muted-foreground">
					{source.title ?? source.path ?? source.url}
				</span>
			</span>
		</>
	);
	return source.linkable === false ? (
		<div
			className={className}
			title={source.url}
			data-research-source={source.url}
		>
			{content}
		</div>
	) : (
		<a
			href={source.url}
			target="_blank"
			rel="noopener noreferrer"
			className={className}
			title={source.url}
			data-research-source={source.url}
		>
			{content}
		</a>
	);
}

function scrollContainerOf(element: HTMLElement): Element | null {
	for (let node = element.parentElement; node; node = node.parentElement) {
		if (
			/(auto|scroll|overlay)/.test(getComputedStyle(node).overflowY) &&
			node.scrollHeight > node.clientHeight
		)
			return node;
	}
	return document.scrollingElement;
}

/**
 * Folding a long list pulls its toggle up and out of view, dropping the reader somewhere further
 * down the answer. Scroll by the same distance so the toggle stays where it was clicked.
 */
function useFoldAnchor(expanded: boolean) {
	const anchorRef = useRef<HTMLButtonElement>(null);
	const topBeforeFold = useRef<number | null>(null);
	useLayoutEffect(() => {
		const before = topBeforeFold.current;
		topBeforeFold.current = null;
		const anchor = anchorRef.current;
		if (expanded || before === null || !anchor) return;
		const shift = anchor.getBoundingClientRect().top - before;
		if (shift)
			scrollContainerOf(anchor)?.scrollBy({ top: shift, behavior: "instant" });
	}, [expanded]);
	const markFold = () => {
		topBeforeFold.current =
			anchorRef.current?.getBoundingClientRect().top ?? null;
	};
	return { anchorRef, markFold };
}

export function ResearchActivity({ steps }: { steps: IPlanStep[] }) {
	const { t } = useTranslation("chat");
	const [showAllQueries, setShowAllQueries] = useState(false);
	const [showAllSources, setShowAllSources] = useState(false);
	const sourceFold = useFoldAnchor(showAllSources);
	const { queries, sources } = collectResearch(steps);
	const earlierQueries = Math.max(0, queries.length - QUERY_PREVIEW_COUNT);
	const queryOffset = showAllQueries ? 0 : earlierQueries;
	const visibleSources = showAllSources
		? sources
		: sources.slice(0, SOURCE_PREVIEW_COUNT);
	const running = steps.some(
		(step) => step.status === "progress" || step.status === "planned",
	);
	const websites = new Set(sources.map((source) => siteKey(source.hostname)))
		.size;
	const activeRead = sources.findLast((source) => source.state === "reading");
	const activeQuery = queries.findLast((query) => query.status === "progress");
	const summary = activeRead
		? t("research.readingHost", "Reading {{host}}", {
				host: activeRead.hostname.replace(/^www\./, ""),
			})
		: activeQuery
			? t("research.searchingWeb", "Searching the web")
			: running
				? sources.length
					? t("research.researchingSources", "Researching sources")
					: t("research.planningSearch", "Planning the search")
				: t("research.label", "Web research");
	const status: PlanStepStatus = running
		? "progress"
		: steps.every((step) => step.status === "failed")
			? "failed"
			: "done";
	const count = (
		<strong
			key="count"
			className="font-medium tabular-nums text-foreground/80"
		/>
	);
	return (
		<RailRow
			node={
				<StepNode status={status}>
					{activeRead ? (
						<WebsiteIcon source={activeRead} className="size-3" />
					) : (
						<Globe aria-hidden="true" />
					)}
				</StepNode>
			}
		>
			<section
				className="min-w-0"
				aria-label={t("research.label", "Web research")}
				data-research-activity
			>
				<output
					className={cn(
						"block truncate font-medium",
						running ? "text-foreground" : "text-foreground/80",
					)}
				>
					{summary}
				</output>
				<DotList>
					<span key="searches">
						<Trans
							t={t}
							i18nKey="research.searchCount"
							count={queries.length}
							components={[count]}
						/>
					</span>
					<span key="pages">
						<Trans
							t={t}
							i18nKey="research.pageCount"
							count={sources.length}
							components={[count]}
						/>
					</span>
					<span key="websites">
						<Trans
							t={t}
							i18nKey="research.websiteCount"
							count={websites}
							components={[count]}
						/>
					</span>
				</DotList>
				{queries.length > 0 && (
					<div className="mt-1.5">
						{earlierQueries > 0 && (
							<button
								type="button"
								onClick={() => setShowAllQueries(!showAllQueries)}
								aria-expanded={showAllQueries}
								className={TEXT_BUTTON_CLASS}
							>
								{showAllQueries
									? t("research.hideEarlier", "Hide earlier searches")
									: t("research.showEarlier", { count: earlierQueries })}
							</button>
						)}
						<ol
							aria-label={t("research.queries", "Search queries")}
							start={queryOffset + 1}
							className="grid gap-0.5"
						>
							{queries.slice(queryOffset).map((query, index) => (
								<li
									key={query.id}
									data-research-query
									className="flex items-start gap-2 text-[12.5px] leading-5"
								>
									<span className="w-4 shrink-0 font-mono text-[11px] tabular-nums text-muted-foreground/50">
										{String(queryOffset + index + 1).padStart(2, "0")}
									</span>
									<span className="min-w-0 flex-1 wrap-break-word text-foreground/75">
										{query.text}
									</span>
									<span
										className="flex h-5 shrink-0 items-center"
										aria-label={
											query.status === "progress"
												? t("research.searching", "Searching")
												: query.status === "failed"
													? t("research.searchFailed", "Search failed")
													: query.status === "planned"
														? t("research.queued", "Queued")
														: t("research.searchComplete", "Search complete")
										}
									>
										{query.status === "progress" ? (
											<span className="size-1.5 rounded-full bg-primary motion-safe:animate-pulse-soft" />
										) : query.status === "failed" ? (
											<CircleMinus className="size-3 text-muted-foreground/70" />
										) : query.status === "done" ? (
											<Check className="size-3 text-muted-foreground/50" />
										) : (
											<span className="size-1.5 rounded-full bg-muted-foreground/40" />
										)}
									</span>
								</li>
							))}
						</ol>
					</div>
				)}
				{sources.length > 0 && (
					<div className="mt-2">
						<section
							aria-label={t("research.sources", "Sources")}
							className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,12rem),1fr))] gap-x-4"
						>
							{visibleSources.map((source) => (
								<SourceCard key={source.url} source={source} />
							))}
						</section>
						{sources.length > SOURCE_PREVIEW_COUNT && (
							<button
								ref={sourceFold.anchorRef}
								type="button"
								onClick={() => {
									if (showAllSources) sourceFold.markFold();
									setShowAllSources(!showAllSources);
								}}
								aria-expanded={showAllSources}
								className={cn(TEXT_BUTTON_CLASS, "mt-0.5")}
							>
								{showAllSources
									? t("research.showFewer", "Show fewer pages")
									: t("research.showAllPages", { count: sources.length })}
							</button>
						)}
					</div>
				)}
				{!sources.length && (
					<p className="mt-1 text-[12.5px] text-muted-foreground/80">
						{running
							? t(
									"research.pendingPages",
									"Pages will appear here as the search progresses.",
								)
							: t("research.noPages", "No source pages were returned.")}
					</p>
				)}
			</section>
		</RailRow>
	);
}
