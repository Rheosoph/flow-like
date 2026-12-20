"use client";

import { useTranslation } from "@flow-like/locales";
import { Gauge, LayoutGrid, MessageCircle } from "lucide-react";
import { useEffect, useMemo } from "react";
import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";
import { cn } from "../../../lib/utils";
import type { PhoneHomeTab } from "./home-mode";
import { useNewExploreApps } from "./use-launchpad-feeds";

const NEW_LIMIT = 3;
const SEEN_LIMIT = 60;

/** Explore apps the person has seen on the Apps tab, so its dot only marks what is new. */
const useSeenNewApps = create<{
	seen: string[];
	markSeen: (ids: readonly string[]) => void;
}>()(
	persist(
		(set) => ({
			seen: [],
			markSeen: (ids) =>
				set((state) => {
					const fresh = ids.filter((id) => !state.seen.includes(id));
					if (fresh.length === 0) return state;
					return { seen: [...fresh, ...state.seen].slice(0, SEEN_LIMIT) };
				}),
		}),
		{
			name: "flow-like.home.seen-new-apps",
			storage: createJSONStorage(() => localStorage),
		},
	),
);

/** The newest Explore apps the person does not have, and whether any of them is unseen. */
export function useNewAppsBadge(): {
	ids: string[];
	unseen: number;
} {
	const { apps } = useNewExploreApps(NEW_LIMIT);
	const seen = useSeenNewApps((state) => state.seen);
	return useMemo(() => {
		const ids = apps.map(([app]) => app.id);
		return { ids, unseen: ids.filter((id) => !seen.includes(id)).length };
	}, [apps, seen]);
}

/** Marks the newest Explore apps as seen while the Apps tab shows them. */
export function useMarkNewAppsSeen() {
	const { ids } = useNewAppsBadge();
	const markSeen = useSeenNewApps((state) => state.markSeen);
	useEffect(() => {
		if (ids.length > 0) markSeen(ids);
	}, [ids, markSeen]);
}

interface TabEntry {
	id: PhoneHomeTab;
	label: string;
	icon: typeof MessageCircle;
}

export interface PhoneTabBarProps {
	/** Null while Home still works out which mode it opens on: no tab is lit yet. */
	tab: PhoneHomeTab | null;
	onSelect: (tab: PhoneHomeTab) => void;
}

/**
 * Chat, Dashboard and Apps as icons at the bottom of a phone; the lit one sits in a pill and a dot
 * on Apps marks new apps in Explore. Hidden while the keyboard is up (global.css).
 */
export function PhoneTabBar({ tab, onSelect }: Readonly<PhoneTabBarProps>) {
	const { t } = useTranslation("nav");
	const { unseen } = useNewAppsBadge();
	const tabs: readonly TabEntry[] = [
		{ id: "chat", label: t("mobile.tabs.chat", "Chat"), icon: MessageCircle },
		{
			id: "dashboard",
			label: t("mobile.tabs.dashboard", "Dashboard"),
			icon: Gauge,
		},
		{ id: "apps", label: t("mobile.tabs.apps", "Apps"), icon: LayoutGrid },
	];
	return (
		<nav
			aria-label={t("mobile.tabs.label", "Home")}
			data-fl-phone-tabs
			className="flex shrink-0 justify-center gap-7 bg-background pt-1.5 pb-[calc(0.5rem+var(--fl-safe-bottom,0px))]"
		>
			{tabs.map((entry) => {
				const active = entry.id === tab;
				const dot = entry.id === "apps" && !active && unseen > 0;
				const Icon = entry.icon;
				return (
					<button
						key={entry.id}
						type="button"
						aria-current={active ? "page" : undefined}
						aria-label={
							dot
								? t("mobile.tabs.appsNew", "Apps, {{count}} new", {
										count: unseen,
									})
								: entry.label
						}
						title={entry.label}
						onClick={() => onSelect(entry.id)}
						className={cn(
							"relative flex h-11 w-17 items-center justify-center rounded-full outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring",
							active
								? "bg-muted text-foreground"
								: "text-muted-foreground hover:bg-muted/50",
						)}
					>
						<Icon
							aria-hidden
							strokeWidth={active ? 2.25 : 1.9}
							className="size-6"
						/>
						{dot && (
							<span
								aria-hidden
								className="absolute top-2 right-5 size-2.25 rounded-full bg-primary ring-2 ring-background"
							/>
						)}
					</button>
				);
			})}
		</nav>
	);
}
