"use client";

import { Settings2 } from "lucide-react";
import { useHub } from "../../hooks/use-hub";
import { userInitials } from "../../lib/user-display";
import { cn } from "../../lib/utils";
import { Avatar, AvatarFallback, AvatarImage } from "../ui/avatar";
import { AccountAvailabilityDot } from "./account-availability-menu";

export const DOCS_URL = "https://docs.flow-like.com";

export const THEMES = ["light", "dark", "system"] as const;
export type ThemeChoice = (typeof THEMES)[number];

function titleCase(value: string): string {
	return value.charAt(0).toUpperCase() + value.slice(1).toLowerCase();
}

/** The plan's name as the hub calls it, else its key in title case. */
export function usePlanName(tier: string | undefined): string | undefined {
	const { hub } = useHub();
	if (!tier) return undefined;
	const named = hub?.tiers?.[tier.toUpperCase()]?.display_name;
	return typeof named === "string" && named ? named : titleCase(tier);
}

export function joinDot(...parts: (string | undefined)[]): string {
	return parts.filter(Boolean).join(" · ");
}

export function AccountAvatar({
	avatar,
	displayName,
	className,
}: Readonly<{ avatar?: string; displayName: string; className?: string }>) {
	return (
		<Avatar
			className={cn(
				"size-8 shrink-0 rounded-full ring-1 ring-border/60",
				className,
			)}
		>
			<AvatarImage src={avatar} alt="" />
			<AvatarFallback className="rounded-full bg-muted text-[11px] font-semibold">
				{userInitials(displayName, "?")}
			</AvatarFallback>
		</Avatar>
	);
}

/** The account chip's face: avatar with unread count and presence, name and subtitle. */
export function TriggerFace({
	avatar,
	displayName,
	signedIn,
	notificationCount,
	compact,
	subtitle,
}: Readonly<{
	avatar?: string;
	displayName: string;
	signedIn: boolean;
	notificationCount: number;
	compact: boolean;
	subtitle: string;
}>) {
	const count = notificationCount > 99 ? "99+" : notificationCount;
	return (
		<>
			<span className="relative shrink-0">
				<AccountAvatar
					avatar={avatar}
					displayName={displayName}
					className={compact ? "size-7" : undefined}
				/>
				{notificationCount > 0 && (
					<span className="absolute -top-1 -right-1 min-w-3.5 rounded-full bg-primary px-1 text-center text-[9px] font-semibold leading-3.5 text-primary-foreground tabular-nums ring-2 ring-sidebar">
						{count}
					</span>
				)}
				{signedIn ? (
					<AccountAvailabilityDot />
				) : (
					<span
						aria-hidden="true"
						className="absolute -right-0.5 -bottom-0.5 size-2 rounded-full bg-muted-foreground ring-2 ring-sidebar"
					/>
				)}
			</span>
			{!compact && (
				<>
					<span className="grid min-w-0 flex-1 gap-0.5 text-left leading-tight group-data-[collapsible=icon]:hidden">
						<span className="truncate text-sm font-medium text-sidebar-foreground">
							{displayName}
						</span>
						<span className="truncate text-xs text-muted-foreground">
							{subtitle}
						</span>
					</span>
					<Settings2 className="ml-auto size-4 shrink-0 text-muted-foreground group-data-[collapsible=icon]:hidden" />
				</>
			)}
		</>
	);
}
