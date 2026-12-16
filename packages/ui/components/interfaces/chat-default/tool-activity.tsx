"use client";

import { useTranslation } from "@flow-like/locales";
import type { TFunction } from "i18next";
import AppWindow from "lucide-react/dist/esm/icons/app-window.js";
import ArrowUpRight from "lucide-react/dist/esm/icons/arrow-up-right.js";
import Database from "lucide-react/dist/esm/icons/database.js";
import FileText from "lucide-react/dist/esm/icons/file-text.js";
import Globe from "lucide-react/dist/esm/icons/globe.js";
import Search from "lucide-react/dist/esm/icons/search.js";
import SquareTerminal from "lucide-react/dist/esm/icons/square-terminal.js";
import Workflow from "lucide-react/dist/esm/icons/workflow.js";
import Wrench from "lucide-react/dist/esm/icons/wrench.js";
import { useId, useState } from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import { cn } from "../../../lib/utils";
import { useBackend } from "../../../state/backend-state";
import { getToolActivityLabel } from "../../../state/global-chat/tool-step-activity";
import type { BotExchangeView } from "../../global-chat/bot-exchange";
import { BotExchangeCard } from "../../global-chat/bot-exchange-card";
import { ComputerPermissionCard } from "../../global-chat/computer-permission-card";
import {
	DetailsBody,
	DetailsToggle,
	DotList,
	RailRow,
	StepNode,
} from "./activity-rail";
import {
	AppMark,
	AppReferenceChip,
	appIconOf,
	useAppMeta,
} from "./app-references";
import type { IPlanStep, IToolActivityDetail } from "./chat-db";
import { translateToolActivityLabel } from "./tool-activity-i18n";
import { TerminalCard } from "./tool-terminal";

export type ActivitySource = NonNullable<
	IToolActivityDetail["sources"]
>[number];

export const ACTIVITY_ICONS = {
	web: Globe,
	search: Search,
	apps: AppWindow,
	files: FileText,
	database: Database,
	workflow: Workflow,
	terminal: SquareTerminal,
	tool: Wrench,
};

export function stepActivityTitle(
	step: IPlanStep,
	t: TFunction<"chat">,
): string {
	const title = step.title.replace(/^(?:↳\s*)+/, "");
	const isToolLabel =
		title === `Using ${step.toolName}` ||
		(step.detail?.kind === "tool_activity" &&
			/^Using [\w./:-]+$/.test(title)) ||
		title === step.toolName ||
		title === "Step" ||
		title === "Working";
	if (step.title && !isToolLabel) return step.title;
	if (step.detail?.kind === "tool_activity")
		return translateToolActivityLabel(step.detail.label, t);
	if (step.toolName) {
		return translateToolActivityLabel(getToolActivityLabel(step.toolName), t);
	}
	return translateToolActivityLabel(step.title, t);
}

/** Use only a public hostname for the icon service, never the request path or query. */
function faviconUrl(hostname: string): string | undefined {
	const host = hostname.toLowerCase();
	if (
		!host.includes(".") ||
		/^[\d.]+$/.test(host) ||
		host.includes(":") ||
		/(?:^|\.)(?:localhost|local|internal|test|invalid|example|lan|home|onion)$/.test(
			host,
		)
	) {
		return undefined;
	}
	return `https://www.google.com/s2/favicons?domain=${encodeURIComponent(host)}&sz=32`;
}

export function WebsiteIcon({
	source,
	className,
}: Readonly<{ source: ActivitySource; className?: string }>) {
	const url = faviconUrl(source.hostname);
	const [failedUrl, setFailedUrl] = useState<string>();
	return url && failedUrl !== url ? (
		<img
			src={url}
			alt=""
			width={16}
			height={16}
			loading="lazy"
			referrerPolicy="no-referrer"
			onError={() => setFailedUrl(url)}
			className={cn("size-4 shrink-0 rounded-sm object-contain", className)}
		/>
	) : (
		<Globe
			className={cn("size-4 shrink-0 text-muted-foreground", className)}
			aria-hidden="true"
		/>
	);
}

const SAVED_APP_ID = /^[a-z][a-z0-9]{23,31}$/;

/** Steps saved before `app` existed kept the raw app id as their target. */
export function activityApp(
	detail: IToolActivityDetail,
): IToolActivityDetail["app"] {
	if (detail.app) return detail.app;
	return detail.category === "apps" &&
		detail.target &&
		SAVED_APP_ID.test(detail.target)
		? { id: detail.target }
		: undefined;
}

function humanize(value: string): string {
	const text = value.replace(/[_-]+/g, " ").trim();
	return text ? text[0].toUpperCase() + text.slice(1) : value;
}

export function botInitial(exchange: BotExchangeView): string {
	return (exchange.calleeName.trim()[0] ?? "?").toUpperCase();
}

const FACT_CLASS = "min-w-0 max-w-full truncate";

/** The app's event by name; an MCP call adds the tool it ran on that server. */
function AppActionText({
	appId,
	eventId,
	eventName,
	eventType,
	mcpTool,
}: Readonly<{
	appId: string;
	eventId: string;
	eventName?: string;
	eventType?: string;
	mcpTool?: string;
}>) {
	const { t } = useTranslation("chat");
	const backend = useBackend();
	const event = useInvoke(
		backend.eventState.getEvent,
		backend.eventState,
		[appId, eventId],
		true,
	);
	const name =
		event.data?.name?.trim() ||
		eventName ||
		(eventType ? humanize(eventType) : t("toolActivity.action", "Action"));
	const description = event.data?.description?.trim();
	return (
		<span className={FACT_CLASS} title={description || name}>
			{name}
			{mcpTool && (
				<span className="ml-1.5 font-mono text-[11.5px] text-muted-foreground/80">
					{mcpTool}
				</span>
			)}
		</span>
	);
}

function ContextText({ text, isQuery }: { text: string; isQuery: boolean }) {
	return (
		<span
			className={cn(FACT_CLASS, "inline-flex items-center gap-1")}
			title={text}
		>
			{isQuery && (
				<Search className="size-3 shrink-0 opacity-70" aria-hidden="true" />
			)}
			<span className="min-w-0 truncate text-foreground/75">{text}</span>
		</span>
	);
}

function SourceLink({ source }: { source: ActivitySource }) {
	const content = (
		<>
			<WebsiteIcon source={source} className="size-3.5" />
			<span className="min-w-0 truncate">
				<span className="text-foreground/80">{source.hostname}</span>
				{source.path && source.path !== "/" && (
					<span className="text-muted-foreground/70">{source.path}</span>
				)}
			</span>
		</>
	);
	const className =
		"group/source inline-flex min-w-0 max-w-full items-center gap-1.5 rounded-sm text-[12.5px] text-muted-foreground";
	if (source.linkable === false) {
		return (
			<span className={className} title={source.url}>
				{content}
			</span>
		);
	}
	return (
		<a
			href={source.url}
			target="_blank"
			rel="noopener noreferrer"
			title={source.url}
			className={cn(
				className,
				"transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40",
			)}
		>
			{content}
			<ArrowUpRight
				className="size-3 shrink-0 opacity-0 transition-opacity group-hover/source:opacity-70 group-focus-visible/source:opacity-70"
				aria-hidden="true"
			/>
		</a>
	);
}

const COUNTRY_SECOND_LEVEL = /^(?:ac|co|com|edu|gov|net|org)\.[a-z]{2}$/;

/** One key per site, so www.adac.de and adac.de, or de. and en.wikipedia.org, count once. */
export function siteKey(hostname: string): string {
	const host = hostname.toLowerCase().replace(/\.$/, "");
	if (host.includes(":") || /^[\d.]+$/.test(host)) return host;
	const labels = host.split(".");
	const tail = labels.slice(-2).join(".");
	return COUNTRY_SECOND_LEVEL.test(tail) ? labels.slice(-3).join(".") : tail;
}

/** The outcome supersedes the in-flight progress note, so the meta line stays one line. */
function activityNote(
	detail: IToolActivityDetail,
	description: string | undefined,
	shown: (string | undefined)[],
) {
	if (detail.permission) return undefined;
	if (detail.outcome) return detail.outcome;
	return description && !shown.includes(description) ? description : undefined;
}

/** A step asks the user to act: a permission it lacks, or another bot it may not ask yet. */
export function activityNeedsUser(detail: IToolActivityDetail): boolean {
	return Boolean(detail.permission) || detail.exchange?.state === "waiting";
}

function AppNode({
	appId,
	status,
	attention,
}: Readonly<{
	appId: string;
	status: IPlanStep["status"];
	attention: boolean;
}>) {
	const meta = useAppMeta(appId);
	return (
		<StepNode status={status} attention={attention} shape="tile">
			<AppMark
				icon={appIconOf(meta.data)}
				className="size-full rounded-md bg-muted text-muted-foreground"
			/>
		</StepNode>
	);
}

function ActivityNode({
	step,
	detail,
}: Readonly<{ step: IPlanStep; detail: IToolActivityDetail }>) {
	const attention = activityNeedsUser(detail);
	const app = activityApp(detail);
	if (app) {
		return (
			<AppNode appId={app.id} status={step.status} attention={attention} />
		);
	}
	if (detail.exchange) {
		return (
			<StepNode status={step.status} attention={attention}>
				<span
					data-initial={botInitial(detail.exchange)}
					className="text-[10px] font-semibold leading-none before:content-[attr(data-initial)]"
				/>
			</StepNode>
		);
	}
	const Icon = ACTIVITY_ICONS[detail.category] ?? Wrench;
	return (
		<StepNode status={step.status} attention={attention}>
			<Icon aria-hidden="true" />
		</StepNode>
	);
}

/** A step that waits on the user is not a failure, even when the tool call itself failed. */
export function StepTitle({
	step,
	title,
	needsUser = false,
}: Readonly<{ step: IPlanStep; title: string; needsUser?: boolean }>) {
	const { t } = useTranslation("chat");
	const failed = step.status === "failed" && !needsUser;
	return (
		<div className="flex min-w-0 items-baseline gap-2">
			<span
				className={cn(
					"min-w-0 truncate font-medium",
					failed
						? "text-muted-foreground"
						: step.status === "progress" || needsUser
							? "text-foreground"
							: "text-foreground/80",
				)}
				title={title}
			>
				{title}
			</span>
			{failed && (
				<span className="shrink-0 text-xs text-muted-foreground/70">
					{t("toolActivity.status.failed", "Not completed")}
				</span>
			)}
		</div>
	);
}

export function ToolActivityRow({
	step,
	detail,
	isExpanded,
	onToggle,
	duration,
}: {
	step: IPlanStep;
	detail: IToolActivityDetail;
	isExpanded: boolean;
	onToggle: (stepId: string) => void;
	duration: string | null;
}) {
	const { t } = useTranslation("chat");
	const reasoningId = useId();
	const hasReasoning = Boolean(step.reasoning?.trim());
	const app = activityApp(detail);
	const context =
		detail.query ?? (app?.id === detail.target ? undefined : detail.target);
	const title = stepActivityTitle(step, t);
	const note = activityNote(detail, step.description?.trim(), [
		context,
		title,
		detail.label,
	]);
	return (
		<RailRow
			node={<ActivityNode step={step} detail={detail} />}
			aside={duration}
			data-tool-activity={detail.category}
		>
			<StepTitle
				step={step}
				title={title}
				needsUser={activityNeedsUser(detail)}
			/>
			<DotList>
				{app && (
					<AppReferenceChip
						key="app"
						appId={app.id}
						fallbackName={app.name}
						variant="link"
					/>
				)}
				{app?.eventId && (
					<AppActionText
						key="event"
						appId={app.id}
						eventId={app.eventId}
						eventName={app.eventName}
						eventType={app.eventType}
						mcpTool={app.mcpTool}
					/>
				)}
				{context && (
					<ContextText
						key="context"
						text={context}
						isQuery={context === detail.query}
					/>
				)}
				{detail.method && (
					<span key="method" className="font-mono text-[11.5px]">
						{detail.method}
					</span>
				)}
				{note && (
					<span
						key="note"
						className={cn(
							"min-w-0 max-w-full",
							step.status === "failed"
								? "line-clamp-2 wrap-break-word"
								: "truncate",
						)}
						title={note}
					>
						{note}
					</span>
				)}
				{hasReasoning && (
					<DetailsToggle
						key="details"
						controls={reasoningId}
						expanded={isExpanded}
						onToggle={() => onToggle(step.id)}
					/>
				)}
			</DotList>
			{detail.sources?.length ? (
				<div className="mt-0.5 flex min-w-0 flex-wrap gap-x-3">
					{detail.sources.map((source) => (
						<SourceLink key={source.url} source={source} />
					))}
				</div>
			) : null}
			{detail.terminal && <TerminalCard terminal={detail.terminal} />}
			{detail.exchange && <BotExchangeCard exchange={detail.exchange} />}
			{detail.permission && <ComputerPermissionCard need={detail.permission} />}
			{isExpanded && hasReasoning && (
				<DetailsBody id={reasoningId} reasoning={step.reasoning ?? ""} />
			)}
		</RailRow>
	);
}
