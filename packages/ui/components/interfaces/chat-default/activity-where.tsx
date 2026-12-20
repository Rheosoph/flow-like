"use client";

import { useTranslation } from "@flow-like/locales";
import Wrench from "lucide-react/dist/esm/icons/wrench.js";
import type { ReactNode } from "react";
import { cn } from "../../../lib/utils";
import { AppMark, appIconOf, useAppMeta } from "./app-references";
import type { IPlanStep, IToolActivityDetail } from "./chat-db";
import {
	ACTIVITY_ICONS,
	type ActivitySource,
	WebsiteIcon,
	activityApp,
	botInitial,
	siteKey,
} from "./tool-activity";

/** The folded summary hints at the sites with a few icons; the count carries the rest. */
const SITE_ICON_LIMIT = 4;
const PLACE_ICON_LIMIT = 3;

interface ActivityWhere {
	readonly apps: Map<string, string | undefined>;
	readonly bots: Map<string, { name: string; initial: string }>;
	readonly categories: Set<IToolActivityDetail["category"]>;
	readonly sites: Map<string, ActivitySource>;
}

/** Where a run of steps went: the apps it used, the bots it asked and the sites it read. */
export function collectWhere(steps: IPlanStep[]): ActivityWhere {
	const where: ActivityWhere = {
		apps: new Map(),
		bots: new Map(),
		categories: new Set(),
		sites: new Map(),
	};
	for (const step of steps) {
		if (step.detail?.kind !== "tool_activity") continue;
		const detail = step.detail;
		const app = activityApp(detail);
		if (app && !where.apps.has(app.id)) where.apps.set(app.id, app.name);
		const exchange = detail.exchange;
		if (exchange) {
			where.bots.set(exchange.calleeId || exchange.calleeName, {
				name: exchange.calleeName,
				initial: botInitial(exchange),
			});
		}
		for (const source of detail.sources ?? []) {
			const key = siteKey(source.hostname);
			if (!where.sites.has(key)) where.sites.set(key, source);
		}
		if (!app && !exchange && !detail.sources?.length) {
			where.categories.add(detail.category);
		}
	}
	return where;
}

export function hasPlaces(where: ActivityWhere): boolean {
	return where.apps.size + where.bots.size + where.sites.size > 0;
}

const MARK_CLASS =
	"inline-flex size-4 shrink-0 items-center justify-center overflow-hidden bg-muted text-muted-foreground ring-2 ring-background";

function AppWhereMark({ appId }: Readonly<{ appId: string }>) {
	const meta = useAppMeta(appId);
	return (
		<span className={cn(MARK_CLASS, "rounded-[5px]")} title={meta.data?.name}>
			<AppMark
				icon={appIconOf(meta.data)}
				className="size-full rounded-none bg-muted text-muted-foreground"
			/>
		</span>
	);
}

/** An overlapping stack of small marks for the places a folded run touched. */
export function WhereMarks({ where }: Readonly<{ where: ActivityWhere }>) {
	const places: ReactNode[] = [
		...[...where.apps.keys()].map((appId) => (
			<AppWhereMark key={`app:${appId}`} appId={appId} />
		)),
		...[...where.bots].map(([key, bot]) => (
			<span
				key={`bot:${key}`}
				title={bot.name}
				data-initial={bot.initial}
				className={cn(
					MARK_CLASS,
					"rounded-full text-[9px] font-semibold leading-none before:content-[attr(data-initial)]",
				)}
			/>
		)),
		...[...where.categories].map((category) => {
			const Icon = ACTIVITY_ICONS[category] ?? Wrench;
			return (
				<span
					key={`category:${category}`}
					className={cn(MARK_CLASS, "rounded-[5px]")}
				>
					<Icon className="size-2.5" aria-hidden="true" />
				</span>
			);
		}),
	].slice(0, PLACE_ICON_LIMIT);
	const sites = [...where.sites].slice(0, SITE_ICON_LIMIT);
	if (!places.length && !sites.length) return null;
	return (
		<span className="flex shrink-0 -space-x-1" aria-hidden="true">
			{places}
			{sites.map(([key, source]) => (
				<span
					key={`site:${key}`}
					title={key}
					data-activity-site
					className={cn(MARK_CLASS, "rounded-full bg-background")}
				>
					<WebsiteIcon source={source} className="size-3" />
				</span>
			))}
		</span>
	);
}

function AppName({
	appId,
	fallback,
}: Readonly<{ appId: string; fallback?: string }>) {
	const meta = useAppMeta(appId);
	return <>{meta.data?.name || fallback || "App"}</>;
}

/** The places by name: "Fleet Tracker · Ledger · 5 websites". */
export function WhereNames({ where }: Readonly<{ where: ActivityWhere }>) {
	const { t } = useTranslation("chat");
	const names: ReactNode[] = [
		...[...where.apps].map(([appId, name]) => (
			<AppName key={`app:${appId}`} appId={appId} fallback={name} />
		)),
		...[...where.bots].map(([key, bot]) => (
			<span key={`bot:${key}`}>{bot.name}</span>
		)),
	];
	return (
		<>
			{names.map((name, index) => (
				<span key={(name as { key?: string }).key ?? index}>
					{index > 0 && " · "}
					{name}
				</span>
			))}
			{where.sites.size > 0 && (
				<span>
					{names.length > 0 && " · "}
					{t("toolActivity.websites", {
						count: where.sites.size,
						defaultValue_one: "{{count}} website",
						defaultValue_other: "{{count}} websites",
					})}
				</span>
			)}
		</>
	);
}
