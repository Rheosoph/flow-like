"use client";

import type { LucideIcon } from "lucide-react";
import { usePathname } from "next/navigation";
import type { ComponentType, ReactNode } from "react";
import { cn } from "../../lib/utils";
import { SidebarMenuButton, SidebarMenuItem } from "../ui/sidebar";
import { ShellLink } from "./shell-link";

export type ShellIcon = LucideIcon | ComponentType<{ className?: string }>;

export function isWithinPath(pathname: string, path: string): boolean {
	return pathname === path || pathname.startsWith(`${path}/`);
}

export interface ShellNavItemProps {
	href: string;
	label: string;
	icon: ShellIcon;
	/** Further path prefixes that count as this item. */
	activePaths?: readonly string[];
	/** Overrides the path match, for items told apart by a query parameter. */
	isActive?: boolean;
	/** Shown at the row's end, e.g. a count. */
	badge?: ReactNode;
	/** `data-guide` target of the guided tour. */
	guide?: string;
	className?: string;
}

/** One row of the sidebar's navigation: icon and label, highlighted on its own pages. */
export function ShellNavItem({
	href,
	label,
	icon: Icon,
	activePaths,
	isActive,
	badge,
	guide,
	className,
}: Readonly<ShellNavItemProps>) {
	const pathname = usePathname() ?? "/";
	const base = href.split(/[?#]/, 1)[0];
	const active =
		isActive ??
		[base, ...(activePaths ?? [])].some((path) => isWithinPath(pathname, path));
	return (
		<SidebarMenuItem className={className}>
			<SidebarMenuButton asChild isActive={active} tooltip={label}>
				<ShellLink
					href={href}
					data-guide={guide}
					aria-current={active ? "page" : undefined}
				>
					<Icon className="size-4" />
					<span className={cn("truncate", badge && "flex-1")}>{label}</span>
					{badge}
				</ShellLink>
			</SidebarMenuButton>
		</SidebarMenuItem>
	);
}
