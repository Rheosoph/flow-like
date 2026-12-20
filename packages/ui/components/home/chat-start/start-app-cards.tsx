"use client";

import { useTranslation } from "@flow-like/locales";
import { PinIcon } from "lucide-react";
import Link from "next/link";
import { useCallback, useMemo } from "react";
import { toast } from "sonner";
import { useInvoke } from "../../../hooks/use-invoke";
import { usePinnedApps, useSetAppPinned } from "../../../hooks/use-pins";
import { useRecentApps } from "../../../hooks/use-recent-apps";
import type { IApp } from "../../../lib/schema/app/app";
import type { IMetadata } from "../../../lib/schema/bit/bit";
import { cn } from "../../../lib/utils";
import { useBackend } from "../../../state/backend-state";
import { appPairs } from "../../library/library-types";
import { AppTypeMark } from "../../ui/app-type-mark";
import { Button } from "../../ui/button";
import { Skeleton } from "../../ui/skeleton";
import { useHomeLibrary } from "../home-content/collections";
import { useHomeScope } from "../home-content/shared";
import { type StartAppPick, rankStartApps } from "./start-apps";

export interface StartAppCard {
	pick: StartAppPick;
	app: IApp;
	metadata?: IMetadata;
}

const SKELETON_CARDS = ["first", "second", "third"] as const;

function updatedAt(app: IApp): number {
	return app.updated_at?.secs_since_epoch ?? 0;
}

/** The apps the start page offers: pinned first, then the most opened, then the latest changed. */
export function useStartAppCards(limit = 3): {
	cards: StartAppCard[];
	loading: boolean;
} {
	const backend = useBackend();
	const library = useHomeLibrary();
	const profile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);
	const pinned = usePinnedApps().appIds;
	const recent = useRecentApps(useHomeScope());
	const profileApps = profile.data?.hub_profile.apps;

	const cards = useMemo(() => {
		const inProfile = new Set((profileApps ?? []).map((app) => app.app_id));
		const pairs = appPairs(library.data)
			.filter(([app]) => inProfile.has(app.id))
			.sort(([a], [b]) => updatedAt(b) - updatedAt(a));
		const byId = new Map(pairs.map(([app, metadata]) => [app.id, metadata]));
		const apps = new Map(pairs.map(([app]) => [app.id, app]));
		return rankStartApps({
			pinned,
			recent,
			library: pairs.map(([app]) => app.id),
			limit,
		}).flatMap((pick): StartAppCard[] => {
			const app = apps.get(pick.appId);
			return app ? [{ pick, app, metadata: byId.get(pick.appId) }] : [];
		});
	}, [library.data, profileApps, pinned, recent, limit]);

	return { cards, loading: library.isLoading || profile.isLoading };
}

/** Whether the app is pinned, and a toggle that says so when the change fails. */
export function useToggleAppPin(appId: string): {
	pinned: boolean;
	pending: boolean;
	toggle: () => void;
} {
	const { t } = useTranslation("chat");
	const pinned = usePinnedApps().isPinned(appId);
	const setPinned = useSetAppPinned();
	const { mutate } = setPinned;
	const toggle = useCallback(() => {
		mutate(
			{ appId, pinned: !pinned },
			{
				onError: () =>
					toast.error(
						t("start.apps.pinFailed", "Couldn't change the pin. Try again."),
					),
			},
		);
	}, [mutate, appId, pinned, t]);
	return { pinned, pending: setPinned.isPending, toggle };
}

export function AppPinToggle({
	appId,
	name,
	className,
}: Readonly<{ appId: string; name: string; className?: string }>) {
	const { t } = useTranslation("chat");
	const { pinned, pending, toggle } = useToggleAppPin(appId);
	return (
		<Button
			type="button"
			variant="ghost"
			size="icon"
			aria-pressed={pinned}
			aria-label={
				pinned
					? t("start.apps.unpin", "Unpin {{name}}", { name })
					: t("start.apps.pin", "Pin {{name}}", { name })
			}
			disabled={pending}
			onClick={toggle}
			className={cn(
				"relative z-10 -mr-2 -mt-1.5 size-8 text-muted-foreground",
				pinned && "text-primary",
				className,
			)}
		>
			<PinIcon className={cn("size-4", pinned && "fill-current")} aria-hidden />
		</Button>
	);
}

function AppCardMeta({ pick }: Readonly<{ pick: StartAppPick }>) {
	const { t } = useTranslation("chat");
	if (pick.openCount)
		return (
			<span className="text-xs text-muted-foreground">
				{t("start.apps.opened", "Opened {{count}} times", {
					count: pick.openCount,
					defaultValue_one: "Opened once",
				})}
			</span>
		);
	if (pick.reason === "pinned")
		return (
			<span className="text-xs text-muted-foreground">
				{t("start.apps.pinned", "Pinned")}
			</span>
		);
	return null;
}

function StartAppCardView({ card }: Readonly<{ card: StartAppCard }>) {
	const { app, metadata, pick } = card;
	const name = metadata?.name ?? app.id;
	return (
		<article className="relative flex min-w-0 flex-col gap-2.5 rounded-2xl border bg-card p-4 text-card-foreground transition-[transform,border-color] hover:border-foreground/25 motion-safe:hover:-translate-y-0.5">
			<div className="flex items-start justify-between">
				<AppTypeMark
					type={app.app_type}
					size={34}
					src={metadata?.icon ?? undefined}
					fallback={name.slice(0, 2).toUpperCase()}
					hideBadge
				/>
				<AppPinToggle appId={app.id} name={name} />
			</div>
			<Link
				href={`/use?id=${encodeURIComponent(app.id)}`}
				className="truncate text-[15px] font-semibold after:absolute after:inset-0 after:rounded-2xl focus-visible:outline-none focus-visible:after:ring-2 focus-visible:after:ring-ring"
			>
				{name}
			</Link>
			{metadata?.description && (
				<p className="line-clamp-2 text-[13px] leading-snug text-muted-foreground">
					{metadata.description}
				</p>
			)}
			<AppCardMeta pick={pick} />
		</article>
	);
}

/** Up to three of the person's apps under the composer, each pinnable, and a way to all of them. */
export function StartAppCards() {
	const { t } = useTranslation("chat");
	const { cards, loading } = useStartAppCards();
	if (!loading && cards.length === 0) return null;
	return (
		<section
			aria-labelledby="start-apps-heading"
			className="flex w-full flex-col gap-2.5"
		>
			<div className="flex items-baseline justify-between gap-3">
				<h2 id="start-apps-heading" className="text-sm font-semibold">
					{t("start.apps.heading", "Your apps")}{" "}
					<span className="font-normal text-muted-foreground">
						{t("start.apps.order", "· pinned first, then most used")}
					</span>
				</h2>
				<Link
					href="/library"
					className="text-[13px] text-primary hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
				>
					{t("start.apps.all", "All apps")}
				</Link>
			</div>
			<div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
				{loading
					? SKELETON_CARDS.map((key) => (
							<Skeleton key={key} className="h-36 rounded-2xl" />
						))
					: cards.map((card) => (
							<StartAppCardView key={card.app.id} card={card} />
						))}
			</div>
		</section>
	);
}
