"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowUpRight, Eye, EyeOff, Heart, Pin, Star } from "lucide-react";
import Link from "next/link";
import type { CSSProperties, MouseEvent } from "react";
import { useAssetImage } from "../../hooks/use-asset-image";
import {
	type ThemeGradient,
	hashToGradient,
	useThemeInfo,
} from "../../hooks/use-theme-gradient";
import { useAppCategoryLabel } from "../../lib/app-category";
import { appTypeMeta } from "../../lib/app-type";
import { appDenProps } from "../../lib/bot-den/app-targets";
import { categoryColor } from "../../lib/category-meta";
import { formatRelativeTime } from "../../lib/date";
import { IAppVisibility } from "../../lib/schema/app/app";
import { cn } from "../../lib/utils";
import { VISIBILITY_META } from "../settings/visibility-status/visibility-meta";
import { AppTypeMark } from "../ui/app-type-mark";
import { monogram } from "./library-layout";
import { type LibraryItem, lastTouchedMs } from "./library-types";
import { isPlainClick, useQuickPress } from "./use-quick-press";

const EASE = "ease-[cubic-bezier(.2,.8,.2,1)]";

/** Shared surface of every library card: lift on hover, settle on press, primary focus ring. */
export const CARD_SURFACE = cn(
	"group/card relative w-full select-none border border-foreground/[0.07] bg-card text-left text-card-foreground outline-none [-webkit-touch-callout:none] touch-manipulation",
	"shadow-[0_1px_2px_rgb(0_0_0/0.04),0_2px_10px_-4px_rgb(0_0_0/0.08)]",
	`transition-[transform,box-shadow,border-color,opacity] duration-300 ${EASE}`,
	"hover:-translate-y-1 hover:border-foreground/[0.12] hover:shadow-[0_2px_4px_rgb(0_0_0/0.04),0_22px_44px_-16px_rgb(0_0_0/0.28)]",
	"active:-translate-y-px active:scale-[.985]",
	"focus-visible:outline-2 focus-visible:outline-offset-[3px] focus-visible:outline-primary",
	"motion-reduce:transition-none motion-reduce:hover:translate-y-0 motion-reduce:active:scale-100",
);

const GRAIN =
	"bg-[radial-gradient(rgb(0_0_0/0.05)_1px,transparent_1.4px)] bg-size-[12px_12px] dark:bg-[radial-gradient(rgb(255_255_255/0.05)_1px,transparent_1.4px)]";

const SHEEN =
	"bg-[linear-gradient(160deg,rgb(255_255_255/0.35),transparent_45%)] dark:bg-[linear-gradient(160deg,rgb(255_255_255/0.06),transparent_45%,rgb(0_0_0/0.25))]";

export function gradientCss(gradient: ThemeGradient): string {
	return `linear-gradient(${gradient.angle}deg, ${gradient.from}, ${gradient.to})`;
}

/** A deeper stop of the app's gradient, dark enough to carry white initials. */
export function tileCss(gradient: ThemeGradient): string {
	return `linear-gradient(${gradient.angle}deg, oklch(0.52 0.11 ${gradient.hue}), oklch(0.64 0.1 ${(gradient.hue + 30) % 360}))`;
}

function monogramInk(hue: number, isDark: boolean): string {
	return isDark
		? `oklch(0.95 0.04 ${hue} / 0.12)`
		: `oklch(0.38 0.09 ${hue} / 0.16)`;
}

/**
 * The app's icon cut to its type's silhouette, sitting in a ring of card
 * colour. The ring is a backing of the same shape, so clipped types keep an
 * even edge.
 */
export function LibraryIconTile({
	item,
	size,
	ring = 3,
	className,
	style,
}: Readonly<{
	item: LibraryItem;
	size: number;
	ring?: number;
	className?: string;
	style?: CSSProperties;
}>) {
	const { primaryHue, isDark } = useThemeInfo();
	const gradient = hashToGradient(item.id, primaryHue, isDark);
	const shape = appTypeMeta(item.app.app_type).shape;
	const inner = size - ring * 2;
	return (
		<span
			className={cn(
				"relative block drop-shadow-[0_6px_16px_rgb(0_0_0/0.2)]",
				className,
			)}
			style={{ width: size, height: size, ...style }}
		>
			<span
				className="absolute inset-0 bg-card"
				style={{ ...shape }}
				aria-hidden="true"
			/>
			<AppTypeMark
				type={item.app.app_type}
				hideBadge={!item.app.app_type}
				size={inner}
				src={item.icon}
				background={tileCss(gradient)}
				fallback={monogram(item.name)}
				style={{ position: "absolute", left: ring, top: ring }}
			/>
		</span>
	);
}

/**
 * Cover art, in order of preference: the thumbnail; the theme gradient with
 * the icon blurred into a glow; the theme gradient with oversized initials.
 * The gradient is painted under the thumbnail too, so a card is never blank
 * while artwork decodes.
 */
function LibraryCover({
	item,
	compact,
	children,
}: Readonly<{
	item: LibraryItem;
	compact: boolean;
	children?: React.ReactNode;
}>) {
	const { primaryHue, isDark } = useThemeInfo();
	const gradient = hashToGradient(item.id, primaryHue, isDark);
	const thumbnail = useAssetImage(item.thumbnail);
	const icon = useAssetImage(item.icon);
	const hasThumbnail = thumbnail.canRender;

	return (
		<span
			className={cn(
				"relative block overflow-hidden bg-card shadow-[inset_0_0_0_1px_rgb(0_0_0/0.04)]",
				compact ? "h-[112px] rounded-[13px]" : "h-[132px] rounded-[14px]",
			)}
		>
			<span
				className="absolute inset-0"
				style={{ background: gradientCss(gradient), opacity: gradient.opacity }}
			/>
			{hasThumbnail ? (
				<img
					ref={thumbnail.imgRef}
					src={thumbnail.src}
					alt=""
					loading="lazy"
					decoding="async"
					draggable={false}
					onLoad={thumbnail.onLoad}
					onError={thumbnail.onError}
					className={cn(
						`absolute inset-0 h-full w-full object-cover transition-[opacity,transform] duration-500 ${EASE} group-hover/card:scale-[1.04] motion-reduce:group-hover/card:scale-100`,
						thumbnail.loaded ? "opacity-100" : "opacity-0",
					)}
				/>
			) : (
				<>
					<span className={cn("absolute inset-0", SHEEN)} />
					{icon.canRender ? (
						<img
							ref={icon.imgRef}
							src={icon.src}
							alt=""
							aria-hidden="true"
							loading="lazy"
							decoding="async"
							draggable={false}
							onLoad={icon.onLoad}
							onError={icon.onError}
							className={cn(
								`absolute left-1/2 top-[46%] h-[150px] w-[150px] -translate-x-1/2 -translate-y-1/2 rounded-[44px] object-cover blur-[34px] saturate-150 transition-[opacity,scale] duration-700 ${EASE} group-hover/card:scale-[1.12] motion-reduce:group-hover/card:scale-100`,
								icon.loaded ? "opacity-50 dark:opacity-55" : "opacity-0",
							)}
						/>
					) : (
						<span
							aria-hidden="true"
							className={`absolute -bottom-10 -right-2 text-[156px] font-bold leading-none tracking-[-0.07em] transition-transform duration-700 ${EASE} group-hover/card:-translate-x-1.5 group-hover/card:-translate-y-1 motion-reduce:transform-none`}
							style={{ color: monogramInk(gradient.hue, isDark) }}
						>
							{monogram(item.name)}
						</span>
					)}
					<span className={cn("absolute inset-0", GRAIN)} />
				</>
			)}
			<VisibilityPill visibility={item.app.visibility} onArt={hasThumbnail} />
			{children}
		</span>
	);
}

function VisibilityPill({
	visibility,
	onArt,
}: Readonly<{ visibility: IAppVisibility; onArt: boolean }>) {
	const meta =
		VISIBILITY_META[visibility] ?? VISIBILITY_META[IAppVisibility.Private];
	const Icon = meta.BadgeIcon;
	return (
		<span
			className={cn(
				"absolute left-2.5 top-2.5 inline-flex h-[22px] items-center gap-[5px] rounded-full border pl-[7px] pr-[9px] text-[11px] font-semibold tracking-[0.01em] backdrop-blur-md",
				onArt
					? "border-white/60 bg-white/85 text-neutral-900"
					: "border-white/70 bg-white/60 text-foreground dark:border-white/10 dark:bg-black/30 dark:text-white",
			)}
		>
			<Icon className="h-[11px] w-[11px]" strokeWidth={2.4} />
			{meta.badgeLabel}
		</span>
	);
}

function CornerBadge({
	toggleMode,
	hidden,
}: Readonly<{ toggleMode: boolean; hidden: boolean }>) {
	if (toggleMode) {
		const Icon = hidden ? EyeOff : Eye;
		return (
			<span
				aria-hidden="true"
				className="absolute right-2.5 top-2.5 grid h-[30px] w-[30px] place-items-center rounded-full bg-white/95 text-neutral-900 shadow-[0_4px_12px_rgb(0_0_0/0.18)]"
			>
				<Icon className="h-3.5 w-3.5" strokeWidth={2.2} />
			</span>
		);
	}
	return (
		<span
			aria-hidden="true"
			className={`absolute right-2.5 top-2.5 grid h-[30px] w-[30px] translate-y-1 place-items-center rounded-full bg-white/95 text-neutral-900 opacity-0 shadow-[0_4px_12px_rgb(0_0_0/0.18)] transition-[opacity,transform] duration-300 ${EASE} group-hover/card:translate-y-0 group-hover/card:opacity-100 group-focus-visible/card:translate-y-0 group-focus-visible/card:opacity-100`}
		>
			<ArrowUpRight className="h-3.5 w-3.5" strokeWidth={2.2} />
		</span>
	);
}

export interface LibraryAppCardProps {
	item: LibraryItem;
	variant?: "grid" | "row";
	/** Phone tiles: shorter cover, no footer. */
	compact?: boolean;
	href: string;
	/** Replaces "Category · edited …". */
	subtitle?: string;
	/** Dot colour beside the subtitle; defaults to the category colour. */
	accent?: string;
	/** ISO time of the user's last open, for the footer and row subtitle. */
	openedAt?: string;
	favorite?: boolean;
	pinned?: boolean;
	/** Visibility mode: clicks toggle the app in the library instead of opening it. */
	toggleMode?: boolean;
	/** In visibility mode: the app is currently hidden from the library. */
	hidden?: boolean;
	onActivate: () => void;
	onQuick: () => void;
}

const MARK =
	"grid h-6 w-6 place-items-center rounded-full bg-white/85 backdrop-blur-md dark:bg-black/35";

function CoverMarks({
	pinned,
	favorite,
}: Readonly<{ pinned: boolean; favorite: boolean }>) {
	if (!pinned && !favorite) return null;
	return (
		<span
			aria-hidden="true"
			className="absolute bottom-2.5 right-2.5 flex gap-1"
		>
			{pinned && (
				<span className={cn(MARK, "text-foreground")}>
					<Pin className="h-3 w-3" strokeWidth={2.4} />
				</span>
			)}
			{favorite && (
				<span className={cn(MARK, "text-primary")}>
					<Heart className="h-3 w-3 fill-current" />
				</span>
			)}
		</span>
	);
}

function useCardText(item: LibraryItem, openedAt?: string) {
	const { t } = useTranslation("common");
	const categoryLabel = useAppCategoryLabel();
	const touched = lastTouchedMs(item);
	const edited = touched > 0 ? formatRelativeTime(touched, "short") : null;
	const opened = openedAt ? formatRelativeTime(openedAt, "long") : null;
	const category = categoryLabel(item.app.primary_category);
	return {
		category,
		categorySub: edited
			? t("libraryCategoryEdited", "{{category}} · edited {{when}}", {
					category,
					when: edited,
				})
			: category,
		openedText: opened
			? t("libraryOpenedWhen", "Opened {{when}}", { when: opened })
			: null,
	};
}

export function LibraryAppCard({
	item,
	variant = "grid",
	compact = false,
	href,
	subtitle,
	accent,
	openedAt,
	favorite = false,
	pinned = false,
	toggleMode = false,
	hidden = false,
	onActivate,
	onQuick,
}: Readonly<LibraryAppCardProps>) {
	const { t } = useTranslation("common");
	const name = item.name || t("untitledApp", "Untitled app");
	const text = useCardText(item, openedAt);
	const dot = accent ?? categoryColor(item.app.primary_category);
	const press = useQuickPress({
		onActivate: (event: MouseEvent) => {
			if (!toggleMode && !isPlainClick(event)) return;
			event.preventDefault();
			onActivate();
		},
		onQuick,
	});
	const den = appDenProps({
		kind: "app",
		appId: item.id,
		id: item.id,
		label: name,
	});
	const label = toggleMode
		? hidden
			? t("libraryShowAppName", "Show {{name}} in your library", { name })
			: t("libraryHideAppName", "Hide {{name}} from your library", { name })
		: name;

	if (variant === "row") {
		const visibility = VISIBILITY_META[item.app.visibility]?.badgeLabel;
		const rowSub = [subtitle ?? text.openedText ?? text.categorySub, visibility]
			.filter(Boolean)
			.join(" · ");
		return (
			<Link
				href={href}
				prefetch={false}
				draggable={false}
				aria-label={label}
				{...den}
				{...press}
				className={cn(
					CARD_SURFACE,
					"flex items-center gap-3.5 rounded-[18px] py-3 pl-3 pr-3.5",
				)}
			>
				<span className="relative shrink-0">
					<RowTile item={item} />
				</span>
				<span className="flex min-w-0 flex-1 flex-col gap-[3px]">
					<span className="truncate text-[14.5px] font-semibold tracking-[-0.01em]">
						{name}
					</span>
					<span className="flex items-center gap-1.5 text-[12.5px] text-muted-foreground">
						<span
							className="h-1.5 w-1.5 shrink-0 rounded-full"
							style={{ background: dot }}
						/>
						<span className="truncate">{rowSub}</span>
					</span>
				</span>
				<span
					aria-hidden="true"
					className={`grid h-8 w-8 shrink-0 place-items-center rounded-full bg-muted text-foreground transition-[transform,background-color,color] duration-300 ${EASE} group-hover/card:-translate-y-px group-hover/card:translate-x-px group-hover/card:bg-foreground group-hover/card:text-background`}
				>
					<ArrowUpRight className="h-[15px] w-[15px]" strokeWidth={2.2} />
				</span>
			</Link>
		);
	}

	const tileSize = compact ? 40 : 46;
	return (
		<Link
			href={href}
			prefetch={false}
			draggable={false}
			aria-label={label}
			{...den}
			{...press}
			className={cn(
				CARD_SURFACE,
				"flex flex-col",
				compact ? "rounded-[18px] p-[5px]" : "rounded-[20px] p-1.5",
				toggleMode && hidden && "opacity-45 saturate-50",
			)}
		>
			<LibraryCover item={item} compact={compact}>
				<CornerBadge toggleMode={toggleMode} hidden={hidden} />
				<CoverMarks pinned={pinned} favorite={favorite} />
			</LibraryCover>
			<LibraryIconTile
				item={item}
				size={tileSize}
				className="absolute"
				style={
					compact
						? { left: 14, top: 112 + 5 - tileSize / 2 }
						: { left: 20, top: 115 }
				}
			/>
			<span
				className={cn(
					"flex flex-col",
					compact ? "px-2 pb-1.5 pt-[26px]" : "px-3 pb-2 pt-8",
				)}
			>
				<span
					className={cn(
						"truncate font-semibold leading-[1.3]",
						compact
							? "text-sm tracking-[-0.01em]"
							: "text-[15.5px] tracking-[-0.012em]",
					)}
				>
					{name}
				</span>
				<span className="mt-[3px] flex items-center gap-1.5 text-[12.5px] text-muted-foreground">
					<span
						className="h-1.5 w-1.5 shrink-0 rounded-full"
						style={{ background: dot }}
					/>
					<span className="truncate">
						{subtitle ?? (compact ? text.category : text.categorySub)}
					</span>
				</span>
				{!compact && (
					<>
						<span className="mb-2.5 mt-3 h-px bg-border/60" />
						<CardFooter item={item} openedText={text.openedText} />
					</>
				)}
			</span>
		</Link>
	);
}

function RowTile({ item }: Readonly<{ item: LibraryItem }>) {
	const { primaryHue, isDark } = useThemeInfo();
	const gradient = hashToGradient(item.id, primaryHue, isDark);
	return (
		<AppTypeMark
			type={item.app.app_type}
			hideBadge={!item.app.app_type}
			size={54}
			src={item.icon}
			background={tileCss(gradient)}
			fallback={monogram(item.name)}
			className="drop-shadow-[0_4px_12px_rgb(0_0_0/0.16)]"
		/>
	);
}

function CardFooter({
	item,
	openedText,
}: Readonly<{ item: LibraryItem; openedText: string | null }>) {
	const { t } = useTranslation("common");
	const ratingCount = item.app.rating_count ?? 0;
	let content: React.ReactNode;
	if (ratingCount > 0) {
		content = (
			<>
				<Star className="h-[13px] w-[13px] fill-amber-400 text-amber-400" />
				<span className="font-semibold text-foreground">
					{(item.app.avg_rating ?? 0).toFixed(1)}
				</span>
				<span>({ratingCount.toLocaleString()})</span>
			</>
		);
	} else if (item.app.visibility === IAppVisibility.Public) {
		content = (
			<span className="truncate">{t("noRatingsYet", "No ratings yet")}</span>
		);
	} else {
		content = (
			<span className="truncate">
				{openedText ?? t("libraryNotOpenedYet", "Not opened yet")}
			</span>
		);
	}
	return (
		<span className="flex min-h-[18px] items-center gap-1.5 whitespace-nowrap text-[12.5px] text-muted-foreground">
			{content}
		</span>
	);
}
