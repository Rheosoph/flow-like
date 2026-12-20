"use client";

import { useTranslation } from "@flow-like/locales";
import {
	CompassIcon,
	ExternalLink,
	GraduationCap,
	PinIcon,
	PinOff,
	Search,
	Workflow,
} from "lucide-react";
import Link from "next/link";
import { type ReactNode, useRef, useState } from "react";
import type { GuideTourId } from "../../../lib/guide/guide-model";
import {
	GUIDE_EXPLORE_ROUTE,
	GUIDE_LIBRARY_ROUTE,
	GUIDE_TOURS,
	guideTargetForNav,
} from "../../../lib/guide/guide-tours";
import { cn } from "../../../lib/utils";
import { useGuideStore } from "../../../state/guide-state";
import { useSpotlightStore } from "../../../state/spotlight-state";
import { PHONE_HEADER_ACTION } from "../../app-shell/mobile/phone-header";
import { PHONE_ROW, PhoneSheet } from "../../app-shell/mobile/phone-sheet";
import { useLongPress } from "../../interfaces/chat-default/message-touch-menu";
import { AppTypeMark } from "../../ui/app-type-mark";
import { useMobileHeader } from "../../ui/mobile-header";
import { Skeleton } from "../../ui/skeleton";
import { useTourTitle } from "./next-ladder";
import { useMarkNewAppsSeen } from "./phone-tab-bar";
import {
	type StartAppCard,
	useStartAppCards,
	useToggleAppPin,
} from "./start-app-cards";
import { useLearnCourses, useNewExploreApps } from "./use-launchpad-feeds";

const GRID_LIMIT = 8;
const LIST_LIMIT = 3;
const TOUR_ORDER: readonly GuideTourId[] = ["use", "build"];
const TOUR_ICONS: Record<GuideTourId, typeof CompassIcon> = {
	use: CompassIcon,
	build: Workflow,
};
const GRID_SKELETONS = ["a", "b", "c", "d"] as const;
const ROW_SKELETONS = ["a", "b"] as const;
const PILL =
	"inline-flex h-8 shrink-0 items-center rounded-full bg-muted px-3.5 text-[13px] font-semibold text-foreground";

function useAppsHeader() {
	const { t } = useTranslation("nav");
	const openSpotlight = useSpotlightStore((state) => state.open);
	useMobileHeader(
		{
			title: t("mobile.tabs.apps", "Apps"),
			right: (
				<button
					type="button"
					aria-label={t("mobile.apps.search", "Search apps")}
					onClick={() => openSpotlight()}
					className={PHONE_HEADER_ACTION}
				>
					<Search aria-hidden className="size-5" />
				</button>
			),
		},
		[t, openSpotlight],
	);
}

function Section({
	title,
	link,
	children,
}: Readonly<{
	title: string;
	link: { href: string; label: string; guide?: string };
	children: ReactNode;
}>) {
	return (
		<section className="flex flex-col gap-1.5">
			<div className="flex items-center justify-between gap-3 px-4">
				<h2 className="m-0 text-[17px] font-semibold">{title}</h2>
				<Link
					href={link.href}
					data-guide={link.guide}
					className="inline-flex min-h-11 items-center text-[15px] text-primary outline-none focus-visible:ring-2 focus-visible:ring-ring"
				>
					{link.label}
				</Link>
			</div>
			{children}
		</section>
	);
}

function Empty({ children }: Readonly<{ children: string }>) {
	return (
		<p className="m-0 px-4 py-2 text-[13px] text-muted-foreground">
			{children}
		</p>
	);
}

function appName(card: Pick<StartAppCard, "app" | "metadata">): string {
	return card.metadata?.name ?? card.app.id;
}

function appHref(appId: string): string {
	return `/use?id=${encodeURIComponent(appId)}`;
}

function AppMark({
	card,
	size,
}: Readonly<{ card: Pick<StartAppCard, "app" | "metadata">; size: number }>) {
	const name = appName(card);
	return (
		<AppTypeMark
			type={card.app.app_type}
			size={size}
			src={card.metadata?.icon ?? undefined}
			fallback={name.slice(0, 2).toUpperCase()}
			hideBadge
		/>
	);
}

function AppTile({
	card,
	pinned,
	onHold,
}: Readonly<{ card: StartAppCard; pinned: boolean; onHold: () => void }>) {
	const { t } = useTranslation("nav");
	const name = appName(card);
	const ref = useRef<HTMLLIElement | null>(null);
	useLongPress(ref, true, onHold);
	return (
		<li ref={ref} className="relative flex min-w-0 flex-col">
			<Link
				href={appHref(card.app.id)}
				className="flex min-w-0 select-none flex-col items-center gap-1.5 rounded-2xl px-0.5 pt-1 pb-1.5 text-center outline-none [-webkit-touch-callout:none] focus-visible:ring-2 focus-visible:ring-ring"
			>
				<span className="relative">
					<AppMark card={card} size={58} />
					{pinned && (
						<span className="absolute -top-1 -right-1 flex size-5 items-center justify-center rounded-full bg-foreground text-background ring-2 ring-background">
							<PinIcon aria-hidden className="size-2.75 fill-current" />
							<span className="sr-only">
								{t("mobile.apps.pinned", "Pinned")}
							</span>
						</span>
					)}
				</span>
				<span className="line-clamp-2 w-full text-xs leading-tight">
					{name}
				</span>
			</Link>
			<button
				type="button"
				onClick={onHold}
				className="sr-only rounded-full text-xs focus-visible:not-sr-only focus-visible:ring-2 focus-visible:ring-ring"
			>
				{t("mobile.apps.options", "Options for {{name}}", { name })}
			</button>
		</li>
	);
}

function AppSheet({
	card,
	onClose,
}: Readonly<{ card: StartAppCard; onClose: () => void }>) {
	const { t } = useTranslation(["nav", "chat"]);
	const name = appName(card);
	const { pinned, pending, toggle } = useToggleAppPin(card.app.id);
	return (
		<PhoneSheet
			open
			onOpenChange={(open) => {
				if (!open) onClose();
			}}
			title={name}
		>
			<div className="flex items-center gap-3 px-2 pt-1 pb-3">
				<AppMark card={card} size={40} />
				<span className="min-w-0 flex-1 truncate text-[15px] font-semibold">
					{name}
				</span>
			</div>
			<Link href={appHref(card.app.id)} onClick={onClose} className={PHONE_ROW}>
				<ExternalLink aria-hidden />
				{t("nav:mobile.apps.open", "Open")}
			</Link>
			<button
				type="button"
				disabled={pending}
				onClick={() => {
					toggle();
					onClose();
				}}
				className={PHONE_ROW}
			>
				{pinned ? <PinOff aria-hidden /> : <PinIcon aria-hidden />}
				{pinned
					? t("chat:start.apps.unpin", "Unpin {{name}}", { name })
					: t("chat:start.apps.pin", "Pin {{name}}", { name })}
			</button>
		</PhoneSheet>
	);
}

function PinnedTile({
	card,
	onHold,
}: Readonly<{ card: StartAppCard; onHold: () => void }>) {
	const { pinned } = useToggleAppPin(card.app.id);
	return <AppTile card={card} pinned={pinned} onHold={onHold} />;
}

function YourApps() {
	const { t } = useTranslation(["nav", "chat"]);
	const { cards, loading } = useStartAppCards(GRID_LIMIT);
	const [held, setHeld] = useState<StartAppCard | null>(null);
	return (
		<Section
			title={t("chat:start.apps.heading", "Your apps")}
			link={{
				href: GUIDE_LIBRARY_ROUTE,
				label: t("nav:mobile.apps.seeAll", "See all"),
				guide: guideTargetForNav(GUIDE_LIBRARY_ROUTE),
			}}
		>
			{loading ? (
				<div className="grid grid-cols-4 gap-x-2 px-3">
					{GRID_SKELETONS.map((key) => (
						<Skeleton key={key} className="mx-auto size-14.5 rounded-2xl" />
					))}
				</div>
			) : cards.length === 0 ? (
				<Empty>
					{t(
						"nav:mobile.launchpad.noApps",
						"Apps you open or pin show up here.",
					)}
				</Empty>
			) : (
				<ul className="m-0 grid list-none grid-cols-4 gap-x-2 gap-y-2.5 px-3 py-0">
					{cards.map((card) => (
						<PinnedTile
							key={card.app.id}
							card={card}
							onHold={() => setHeld(card)}
						/>
					))}
				</ul>
			)}
			{held && <AppSheet card={held} onClose={() => setHeld(null)} />}
		</Section>
	);
}

function HubRow({
	icon,
	title,
	detail,
	action,
	href,
	onSelect,
}: Readonly<{
	icon: ReactNode;
	title: string;
	detail?: string | null;
	action?: ReactNode;
	href?: string;
	onSelect?: () => void;
}>) {
	const body = (
		<>
			{icon}
			<span className="flex min-w-0 flex-1 flex-col leading-snug">
				<span className="truncate text-[15px] font-medium">{title}</span>
				{detail && (
					<span className="truncate text-[13px] text-muted-foreground">
						{detail}
					</span>
				)}
			</span>
			{action}
		</>
	);
	const className = cn(PHONE_ROW, "min-h-15 gap-3 py-1.5 [&_svg]:size-5");
	return (
		<li>
			{href ? (
				<Link href={href} className={className}>
					{body}
				</Link>
			) : (
				<button type="button" onClick={onSelect} className={className}>
					{body}
				</button>
			)}
		</li>
	);
}

function RowIcon({ children }: Readonly<{ children: ReactNode }>) {
	return (
		<span className="flex size-11 shrink-0 items-center justify-center rounded-[12px] bg-muted text-foreground">
			{children}
		</span>
	);
}

function RowList({
	loading,
	children,
}: Readonly<{ loading: boolean; children: ReactNode }>) {
	if (loading)
		return (
			<div className="flex flex-col gap-2 px-4 py-1">
				{ROW_SKELETONS.map((key) => (
					<Skeleton key={key} className="h-13 rounded-xl" />
				))}
			</div>
		);
	return <ul className="m-0 flex list-none flex-col p-0 px-1.5">{children}</ul>;
}

function NewInExplore() {
	const { t } = useTranslation(["nav", "common"]);
	const { apps, loading } = useNewExploreApps(LIST_LIMIT);
	return (
		<Section
			title={t("nav:mobile.apps.new", "New in Explore")}
			link={{
				href: GUIDE_EXPLORE_ROUTE,
				label: t("common:explore", "Explore"),
				guide: guideTargetForNav(GUIDE_EXPLORE_ROUTE),
			}}
		>
			{!loading && apps.length === 0 ? (
				<Empty>
					{t("nav:mobile.launchpad.noNew", "Nothing new in Explore right now.")}
				</Empty>
			) : (
				<RowList loading={loading}>
					{apps.map(([app, metadata]) => (
						<HubRow
							key={app.id}
							icon={<AppMark card={{ app, metadata }} size={44} />}
							title={metadata?.name ?? app.id}
							detail={metadata?.description}
							action={
								<span className={PILL}>
									{t("nav:mobile.launchpad.get", "Get")}
								</span>
							}
							href={`/store?id=${encodeURIComponent(app.id)}`}
						/>
					))}
				</RowList>
			)}
		</Section>
	);
}

function Learn() {
	const { t } = useTranslation(["nav", "common"]);
	const tourTitle = useTourTitle();
	const run = useGuideStore((state) => state.run);
	const completed = useGuideStore((state) => state.completed);
	const startTour = useGuideStore((state) => state.startTour);
	const { courses, loading } = useLearnCourses(LIST_LIMIT);
	const tours = TOUR_ORDER.filter(
		(tour) => !completed.includes(tour) && run?.tour !== tour,
	);
	const empty = !loading && tours.length === 0 && courses.length === 0;
	return (
		<Section
			title={t("nav:mobile.launchpad.learn", "Learn")}
			link={{ href: "/learn", label: t("common:university", "University") }}
		>
			{empty ? (
				<Empty>
					{t("nav:mobile.launchpad.noLearn", "Courses are in the University.")}
				</Empty>
			) : (
				<RowList loading={loading && tours.length === 0}>
					{tours.map((tour) => {
						const Icon = TOUR_ICONS[tour];
						return (
							<HubRow
								key={tour}
								icon={
									<RowIcon>
										<Icon aria-hidden />
									</RowIcon>
								}
								title={tourTitle(tour)}
								detail={t("nav:mobile.launchpad.tourSteps", {
									count: GUIDE_TOURS[tour].steps.filter(
										(step) => !step.requires,
									).length,
								})}
								action={
									<span className={PILL}>
										{t("nav:mobile.launchpad.start", "Start")}
									</span>
								}
								onSelect={() => startTour(tour)}
							/>
						);
					})}
					{courses.map((course) => (
						<HubRow
							key={course.id}
							icon={
								<RowIcon>
									<GraduationCap aria-hidden />
								</RowIcon>
							}
							title={course.name ?? ""}
							detail={
								course.estimated_minutes > 0
									? t("nav:mobile.launchpad.minutes", {
											count: course.estimated_minutes,
										})
									: course.description
							}
							href={`/learn/course?courseId=${encodeURIComponent(course.id)}`}
						/>
					))}
				</RowList>
			)}
		</Section>
	);
}

/**
 * Home's Apps tab on a phone: the person's apps as a grid (hold one to pin it), what is new in
 * Explore, and tours and courses to learn from. Search in the header opens the ⌘K palette.
 */
export function PhoneAppsHub() {
	useAppsHeader();
	useMarkNewAppsSeen();
	return (
		<main
			data-home-mode="apps"
			className="flex min-h-0 min-w-0 flex-1 flex-col gap-5 overflow-y-auto overscroll-contain pt-2 pb-4"
		>
			<YourApps />
			<NewInExplore />
			<Learn />
		</main>
	);
}
