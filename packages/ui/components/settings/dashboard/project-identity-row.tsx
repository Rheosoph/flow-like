"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
import type { ComponentProps, ReactNode } from "react";
import type { IApp, IMetadata } from "../../../lib";
import { CONFIG_ROUTES, configHref } from "../../../lib/config-nav";
import { cn, sanitizeImageUrl } from "../../../lib/utils";
import { AppTypeLabel, AppTypeMark } from "../../ui/app-type-mark";
import { Badge } from "../../ui/badge";
import { Button } from "../../ui/button";
import { Card } from "../../ui/card";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../ui/tooltip";
import { VisibilityBadge } from "./dashboard-primitives";
import type { DashboardPermissions } from "./use-project-signals";

/**
 * A control that stays visible when the role cannot use it, with the reason
 * attached. A silently disabled button reads as a bug; a disabled button that
 * names the missing permission reads as an access boundary.
 *
 * The wrapping span is required: a disabled button swallows pointer events, so
 * the tooltip would never open on the trigger itself. It always carries
 * `inline-flex` so the wrapped control keeps the width it had while enabled —
 * a bare `display: inline` span does not stretch a `flex-1` child.
 * Shared by the dashboards rather than redefined in each.
 */
export function GuardedAction({
	allowed,
	reason,
	className,
	children,
}: Readonly<{
	allowed: boolean;
	reason: string;
	className?: string;
	children: ReactNode;
}>) {
	if (allowed) return <>{children}</>;
	return (
		<Tooltip>
			<TooltipTrigger asChild>
				<span className={cn("inline-flex", className)}>{children}</span>
			</TooltipTrigger>
			<TooltipContent side="bottom">{reason}</TooltipContent>
		</Tooltip>
	);
}

type ButtonProps = ComponentProps<typeof Button>;

/**
 * A route link that stays visible when the role cannot follow it, carrying the
 * same reason a {@link GuardedAction} would.
 */
export function GuardedLinkButton({
	allowed,
	reason,
	href,
	variant = "outline",
	size = "sm",
	className,
	wrapperClassName,
	children,
}: Readonly<{
	allowed: boolean;
	reason: string;
	href: string;
	variant?: ButtonProps["variant"];
	size?: ButtonProps["size"];
	className?: string;
	wrapperClassName?: string;
	children: ReactNode;
}>) {
	if (allowed) {
		return (
			<Button asChild variant={variant} size={size} className={className}>
				<Link href={href}>{children}</Link>
			</Button>
		);
	}
	return (
		<GuardedAction allowed={false} reason={reason} className={wrapperClassName}>
			<Button variant={variant} size={size} className={className} disabled>
				{children}
			</Button>
		</GuardedAction>
	);
}

/**
 * The compact identity strip shared by both dashboards. The icon and name lead
 * to Listing, where everything about how the project presents itself lives.
 */
export function ProjectIdentityRow({
	appId,
	app,
	metadata,
	permissions,
	statusSlot,
	actions,
}: Readonly<{
	appId: string;
	app: IApp;
	metadata: IMetadata;
	permissions: DashboardPermissions;
	statusSlot?: ReactNode;
	actions?: ReactNode;
}>) {
	const { t } = useTranslation("settings");
	const listingHref = configHref(CONFIG_ROUTES.listing, appId);
	const mark = (
		<AppTypeMark
			type={app.app_type}
			size={40}
			src={sanitizeImageUrl(metadata.icon ?? undefined, "/app-logo.webp")}
			fallback={(metadata.name ?? "").substring(0, 2).toUpperCase()}
		/>
	);

	return (
		<Card className="flex min-w-0 flex-col items-stretch gap-3 px-3 py-3 sm:flex-row sm:items-center sm:px-4">
			<div className="flex min-w-0 flex-1 items-center gap-3">
				{permissions.canWriteMeta ? (
					<Link
						href={listingHref}
						className="shrink-0 rounded-lg"
						aria-label={t("editListing", "Edit listing")}
					>
						{mark}
					</Link>
				) : (
					<span className="shrink-0">{mark}</span>
				)}

				<div className="min-w-0 flex-1">
					<div className="flex flex-wrap items-center gap-2">
						<h1 className="truncate text-base font-semibold tracking-tight">
							{permissions.canWriteMeta ? (
								<Link href={listingHref} className="hover:underline">
									{metadata.name}
								</Link>
							) : (
								metadata.name
							)}
						</h1>
						<VisibilityBadge visibility={app.visibility} />
						{app.version && (
							<Badge
								variant="outline"
								className="text-xs"
							>{`v${app.version}`}</Badge>
						)}
						{statusSlot}
					</div>
					<p className="flex items-center gap-2 truncate text-xs text-muted-foreground">
						<AppTypeLabel type={app.app_type} className="shrink-0" />
						{metadata.description && (
							<>
								<span aria-hidden>·</span>
								<span className="truncate">{metadata.description}</span>
							</>
						)}
					</p>
				</div>
			</div>

			{actions && (
				<div className="flex min-w-0 flex-wrap items-center gap-2 sm:ml-auto sm:shrink-0 sm:flex-nowrap">
					{actions}
				</div>
			)}
		</Card>
	);
}
