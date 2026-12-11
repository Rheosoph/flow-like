"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
import type { ReactNode } from "react";
import { cn } from "../../../../lib/utils";
import { useGovOverview } from "./api";
import { govHref } from "./links";

export type GovSection =
	| "overview"
	| "projects"
	| "models"
	| "reviews"
	| "compliance";

export type GovComplianceSection = "ai_act" | "policies" | "audit";

function TabBadge({ count }: { count: number | undefined }) {
	if (!count) return null;
	return (
		<span className="inline-flex h-[18px] min-w-[18px] items-center justify-center rounded-full bg-warning-bg px-1.5 text-[11px] font-semibold text-warning">
			{count}
		</span>
	);
}

function GovernanceTabs({ current }: { current: GovSection }) {
	const { t } = useTranslation("admin");
	const overview = useGovOverview();
	const badges = overview.data?.badges;
	const tabs: {
		id: GovSection;
		label: string;
		href: string;
		badge?: number;
	}[] = [
		{
			id: "overview",
			label: t("govTabOverview", "Overview"),
			href: govHref.overview(),
		},
		{
			id: "projects",
			label: t("govTabProjects", "Projects"),
			href: govHref.projects(),
		},
		{
			id: "models",
			label: t("govTabModels", "Models"),
			href: govHref.models(),
			badge: badges?.models,
		},
		{
			id: "reviews",
			label: t("govTabReviews", "Reviews"),
			href: govHref.reviews(),
			badge: badges?.reviews,
		},
		{
			id: "compliance",
			label: t("govTabCompliance", "Compliance"),
			href:
				overview.data?.aiActEnabled === false
					? govHref.policies()
					: govHref.aiAct(),
			badge: badges?.compliance,
		},
	];
	return (
		<nav
			aria-label={t("govNavLabel", "Governance")}
			className="flex flex-wrap gap-1 border-b bg-background px-4 sm:px-6"
		>
			{tabs.map((tab) => (
				<Link
					key={tab.id}
					href={tab.href}
					aria-current={tab.id === current ? "page" : undefined}
					className={cn(
						"inline-flex h-11 items-center gap-1.5 border-b-2 border-transparent px-3 text-sm font-medium text-muted-foreground transition-colors hover:text-foreground",
						tab.id === current && "border-primary text-foreground",
					)}
				>
					{tab.label}
					<TabBadge count={tab.badge} />
				</Link>
			))}
		</nav>
	);
}

/** Page frame for every Governance screen: section tabs, then a centred column. */
export function GovernanceShell({
	section,
	children,
	wide = false,
	flush = false,
}: {
	section: GovSection;
	children: ReactNode;
	/** Full-width body for split layouts such as Reviews. */
	wide?: boolean;
	/** No padding or scroll container; the page manages its own scrolling. */
	flush?: boolean;
}) {
	return (
		<main className="flex h-full min-h-0 w-full grow flex-col overflow-hidden bg-background">
			<GovernanceTabs current={section} />
			{flush ? (
				<div className="flex min-h-0 flex-1 flex-col">{children}</div>
			) : (
				<div className="flex-1 overflow-y-auto">
					<div
						className={cn(
							"mx-auto flex flex-col gap-6 px-4 py-6 sm:px-8 sm:py-8",
							wide ? "max-w-none" : "max-w-6xl",
						)}
					>
						{children}
					</div>
				</div>
			)}
		</main>
	);
}

/** Pill navigation between the Compliance sub-pages. */
export function ComplianceNav({ current }: { current: GovComplianceSection }) {
	const { t } = useTranslation("admin");
	const overview = useGovOverview();
	const items: { id: GovComplianceSection; label: string; href: string }[] = [
		...(overview.data?.aiActEnabled === false
			? []
			: [
					{
						id: "ai_act" as const,
						label: t("govEuAiAct", "EU AI Act"),
						href: govHref.aiAct(),
					},
				]),
		{
			id: "policies",
			label: t("govPolicies", "Policies"),
			href: govHref.policies(),
		},
		{
			id: "audit",
			label: t("govAuditExports", "Audit & exports"),
			href: govHref.audit(),
		},
	];
	return (
		<nav
			aria-label={t("govComplianceNav", "Compliance")}
			className="flex flex-wrap gap-1.5"
		>
			{items.map((item) => (
				<Link
					key={item.id}
					href={item.href}
					aria-current={item.id === current ? "page" : undefined}
					className={cn(
						"inline-flex h-8 items-center rounded-full border px-3.5 text-sm font-medium text-muted-foreground transition-colors hover:text-foreground",
						item.id === current &&
							"border-foreground bg-foreground text-background hover:text-background",
					)}
				>
					{item.label}
				</Link>
			))}
		</nav>
	);
}

/** Page title row with an optional description and actions on the right. */
export function GovPageHeader({
	title,
	description,
	actions,
	children,
}: {
	title: ReactNode;
	description?: ReactNode;
	actions?: ReactNode;
	children?: ReactNode;
}) {
	return (
		<div className="flex flex-wrap items-end gap-4">
			<div className="min-w-0 flex-1 basis-[420px]">
				<h1 className="text-2xl font-semibold tracking-tight">{title}</h1>
				{description ? (
					<p className="mt-1.5 text-sm text-muted-foreground">{description}</p>
				) : null}
				{children}
			</div>
			{actions ? (
				<div className="flex flex-wrap items-center gap-2">{actions}</div>
			) : null}
		</div>
	);
}

/** Bordered white card used across Governance screens. */
export function GovCard({
	children,
	className,
	...props
}: React.HTMLAttributes<HTMLElement> & { children: ReactNode }) {
	return (
		<section className={cn("rounded-xl border bg-card", className)} {...props}>
			{children}
		</section>
	);
}
