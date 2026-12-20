"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { type ReactNode, useMemo, useState } from "react";
import type { INavigationItemState } from "../../../lib/config-nav";
import {
	SETTINGS_HREF,
	type SectionAnchor,
	type SectionBadge,
	type SectionSuggestion,
	canPinMore,
	groupSections,
	searchSections,
} from "../../../lib/config-sections";
import { cn } from "../../../lib/utils";
import { ConfigNavRow } from "../permission/config-nav-row";
import {
	PinToggle,
	SearchHits,
	SectionCountBadge,
	SectionSearchInput,
	SuggestionCard,
	sectionHref,
} from "./section-parts";

export interface SectionsBrowserProps {
	appId: string;
	items: readonly INavigationItemState[];
	activeHref?: string;
	anchors: readonly SectionAnchor[];
	pins: readonly string[];
	badges: ReadonlyMap<string, SectionBadge>;
	marked: ReadonlySet<string>;
	suggestions: readonly SectionSuggestion[];
	recent: readonly INavigationItemState[];
	onTogglePin: (href: string) => void;
	onNavigate: () => void;
	onLockClick: (item: INavigationItemState) => void;
	/** The app's own blocks, such as where it was forked from. */
	about?: ReactNode;
}

/** Search state shared by the desktop panel and the phone sheet. */
export function useSectionSearch(
	appId: string,
	items: readonly INavigationItemState[],
	anchors: readonly SectionAnchor[],
	onNavigate: () => void,
) {
	const router = useRouter();
	const [query, setQuery] = useState("");
	const hits = useMemo(
		() => searchSections(items, anchors, query),
		[items, anchors, query],
	);
	const openFirst = () => {
		const first = hits[0];
		if (!first || first.item.lock) return;
		router.push(sectionHref(appId, first.item.href, first.anchor?.hash));
		onNavigate();
	};
	return { query, setQuery, hits, openFirst, searching: !!query.trim() };
}

function SectionHeading({ children }: Readonly<{ children: ReactNode }>) {
	return <h3 className="px-1 text-sm font-semibold">{children}</h3>;
}

/**
 * Every section of the app in one panel under the bar: what needs you first,
 * then where you were, then the whole map with a pin on each row.
 */
export function AllSectionsPanel({
	appId,
	items,
	activeHref,
	anchors,
	pins,
	badges,
	marked,
	suggestions,
	recent,
	onTogglePin,
	onNavigate,
	onLockClick,
	about,
}: Readonly<SectionsBrowserProps>) {
	const { t } = useTranslation("settings");
	const search = useSectionSearch(appId, items, anchors, onNavigate);
	const groups = useMemo(() => groupSections(items), [items]);
	const roomForPins = canPinMore(pins);

	return (
		<div className="flex max-h-[min(44rem,calc(100dvh-7rem))] flex-col">
			<div className="border-b p-3">
				<SectionSearchInput
					value={search.query}
					onChange={search.setQuery}
					onSubmit={search.openFirst}
					inputClassName="h-10 text-sm"
				/>
			</div>
			<div className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-4">
				{search.searching ? (
					<SearchHits
						appId={appId}
						hits={search.hits}
						rowClassName="min-h-10 text-sm"
						onNavigate={onNavigate}
						onLockClick={onLockClick}
					/>
				) : (
					<div className="flex gap-6">
						<div className="flex min-w-0 flex-1 flex-col gap-5">
							{suggestions.length > 0 && (
								<section
									aria-label={t("configShell.suggested", "Suggested")}
									className="flex flex-col gap-2"
								>
									<div className="flex items-baseline gap-3">
										<SectionHeading>
											{t("configShell.suggested", "Suggested")}
										</SectionHeading>
										<span className="text-xs text-muted-foreground">
											{t(
												"configShell.suggestedHint",
												"From what needs you and the sections you open next",
											)}
										</span>
									</div>
									<div className="grid grid-cols-[repeat(auto-fill,minmax(15rem,1fr))] gap-2">
										{suggestions.map((suggestion) => (
											<SuggestionCard
												key={suggestion.item.href}
												appId={appId}
												suggestion={suggestion}
												onNavigate={onNavigate}
												onLockClick={onLockClick}
											/>
										))}
									</div>
								</section>
							)}

							{recent.length > 0 && (
								<section
									aria-label={t("configShell.recent", "Recent")}
									className="flex flex-wrap items-center gap-2"
								>
									<SectionHeading>
										{t("configShell.recent", "Recent")}
									</SectionHeading>
									{recent.map((item) => (
										<RecentChip
											key={item.href}
											appId={appId}
											item={item}
											onNavigate={onNavigate}
											onLockClick={onLockClick}
										/>
									))}
								</section>
							)}

							<div className="grid grid-cols-[repeat(auto-fit,minmax(12.5rem,1fr))] gap-x-6 gap-y-5">
								{groups.map(({ group, items: groupItems }) => (
									<section key={group} aria-label={group}>
										<p className="px-3 pb-1 text-[11px] font-semibold tracking-wider text-muted-foreground/80 uppercase">
											{group}
										</p>
										<div className="flex flex-col gap-0.5">
											{groupItems.map((item) => {
												const pinned = pins.includes(item.href);
												const badge = badges.get(item.href);
												return (
													<div
														key={item.href}
														className="group/row flex items-center gap-0.5"
													>
														<div className="min-w-0 flex-1">
															<ConfigNavRow
																item={item}
																appId={appId}
																variant="sidebar"
																active={item.href === activeHref}
																onNavigate={onNavigate}
																onLockClick={onLockClick}
																trailing={
																	badge ? (
																		<SectionCountBadge
																			badge={badge}
																			className="ml-auto"
																		/>
																	) : marked.has(item.href) ? (
																		<span className="ml-auto size-2 shrink-0 rounded-full bg-primary" />
																	) : undefined
																}
															/>
														</div>
														{item.href === SETTINGS_HREF ? (
															<span aria-hidden className="size-7 shrink-0" />
														) : (
															<PinToggle
																item={item}
																pinned={pinned}
																disabled={!roomForPins}
																onToggle={() => onTogglePin(item.href)}
																className={cn(
																	"size-7",
																	!pinned &&
																		"opacity-0 group-hover/row:opacity-100 focus-visible:opacity-100",
																)}
															/>
														)}
													</div>
												);
											})}
										</div>
									</section>
								))}
							</div>
						</div>
						{about && (
							<aside className="flex w-64 shrink-0 flex-col gap-2">
								{about}
							</aside>
						)}
					</div>
				)}
			</div>
			<p className="border-t px-4 py-2 text-xs text-muted-foreground">
				{t(
					"configShell.panelFooter",
					"Pin up to six sections to the bar. Settings always stays on the right.",
				)}
			</p>
		</div>
	);
}

export function RecentChip({
	appId,
	item,
	onNavigate,
	onLockClick,
	className,
}: Readonly<{
	appId: string;
	item: INavigationItemState;
	onNavigate: () => void;
	onLockClick: (item: INavigationItemState) => void;
	className?: string;
}>) {
	const Icon = item.icon;
	const classes = cn(
		"inline-flex shrink-0 items-center gap-1.5 rounded-full border bg-card/60 px-3 text-sm whitespace-nowrap outline-none transition-colors hover:border-primary/40 hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring h-8",
		className,
	);
	const body = (
		<>
			<Icon aria-hidden className="size-3.5" />
			{item.label}
		</>
	);
	if (item.lock)
		return (
			<button
				type="button"
				className={classes}
				onClick={() => onLockClick(item)}
			>
				{body}
			</button>
		);
	return (
		<Link
			href={sectionHref(appId, item.href)}
			onClick={onNavigate}
			className={classes}
		>
			{body}
		</Link>
	);
}
