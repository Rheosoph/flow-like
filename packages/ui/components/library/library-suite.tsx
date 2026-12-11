"use client";

import { useTranslation } from "@flow-like/locales";
import { ChevronDown, Layers, Plus, X } from "lucide-react";
import Link from "next/link";
import type { ReactNode } from "react";
import { hashToGradient, useThemeInfo } from "../../hooks/use-theme-gradient";
import { formatRelativeTime } from "../../lib/date";
import { cn } from "../../lib/utils";
import {
	VISIBILITY_META,
	fromWireVisibility,
} from "../settings/visibility-status/visibility-meta";
import { AppTypeMark } from "../ui/app-type-mark";
import {
	Sheet,
	SheetClose,
	SheetContent,
	SheetDescription,
	SheetTitle,
} from "../ui/sheet";
import { CARD_SURFACE, tileCss } from "./library-card";
import {
	GRID_GAP,
	NOTCH_SIZE,
	type SuiteGroup,
	monogram,
	notchOffset,
} from "./library-layout";
import type { LibraryItem } from "./library-types";
import { useQuickPress } from "./use-quick-press";

/** The suite "ink": near-black in light themes, deeper than the card in dark ones. */
const SUITE_BG =
	"bg-foreground dark:bg-[color-mix(in_oklch,var(--card)_55%,black)]";
const SUITE_BORDER =
	"border-foreground dark:border-[color-mix(in_oklch,var(--card)_55%,black)]";
const SUITE_LIGHT =
	"bg-[linear-gradient(155deg,rgb(255_255_255/0.10)_0%,rgb(255_255_255/0)_44%,rgb(0_0_0/0.28)_100%)]";
const SUITE_GRAIN =
	"bg-[radial-gradient(rgb(255_255_255/0.07)_1px,transparent_1.4px)] bg-size-[12px_12px]";
const SIDE_WIDTH = 300;
const STACK_BELOW = 760;
const MAX_AVATARS = 4;

/** Radix `onOpenAutoFocus`: focus the panel itself, so no control opens with a focus ring or before it is enabled. */
export function focusPanel(event: Event) {
	event.preventDefault();
	(event.currentTarget as HTMLElement | null)?.focus();
}

export function suiteName(suite: SuiteGroup, fallback: string): string {
	return suite.group.name?.trim() || suite.group.use_case?.trim() || fallback;
}

function useSuiteText(suite: SuiteGroup) {
	const { t } = useTranslation("common");
	const name = suiteName(suite, t("untitledSuite", "Untitled suite"));
	const visibility =
		VISIBILITY_META[fromWireVisibility(suite.group.visibility)].badgeLabel;
	const count = suite.items.length;
	const edited =
		suite.group.updated_at > 0
			? formatRelativeTime(suite.group.updated_at * 1000, "short")
			: null;
	return {
		name,
		visibility,
		kicker: t("librarySuiteKicker", "Suite · {{count}} apps", { count }),
		meta: edited
			? t("librarySuiteMetaEdited", "{{visibility}} · edited {{when}}", {
					visibility,
					when: edited,
				})
			: visibility,
		sub: t("librarySuiteSub", "Suite · {{visibility}} · {{count}} apps", {
			visibility,
			count,
		}),
		description:
			suite.group.description?.trim() ||
			t(
				"librarySuiteNoDescription",
				"No description yet. Add one in suite settings.",
			),
		appsIn: t("libraryAppsInSuite", "Apps in {{name}}", { name }),
	};
}

/** `span` inside the card's button, `div` where it holds block content. */
function SuiteSurface({
	as: Tag = "span",
	className,
	children,
}: Readonly<{
	as?: "span" | "div";
	className?: string;
	children?: ReactNode;
}>) {
	return (
		<Tag className={cn("relative block overflow-hidden", SUITE_BG, className)}>
			<span className={cn("absolute inset-0", SUITE_LIGHT)} />
			<span className={cn("absolute inset-0", SUITE_GRAIN)} />
			{children}
		</Tag>
	);
}

function MemberAvatar({
	item,
	size,
	overlap,
}: Readonly<{ item: LibraryItem; size: number; overlap: number }>) {
	const { primaryHue, isDark } = useThemeInfo();
	const gradient = hashToGradient(item.id, primaryHue, isDark);
	return (
		<span
			className={cn(
				"relative grid shrink-0 place-items-center overflow-hidden rounded-[30%] border-[3px] shadow-[0_8px_18px_rgb(0_0_0/0.28)]",
				SUITE_BORDER,
			)}
			style={{ width: size, height: size, marginLeft: -overlap }}
		>
			<AppTypeMark
				type={null}
				hideBadge
				size={size - 6}
				src={item.icon}
				background={tileCss(gradient)}
				fallback={monogram(item.name)}
			/>
		</span>
	);
}

export function MemberStack({
	items,
	size,
	overlap,
}: Readonly<{ items: LibraryItem[]; size: number; overlap: number }>) {
	return (
		<span className="relative flex" style={{ paddingLeft: overlap }}>
			{items.slice(0, MAX_AVATARS).map((item) => (
				<MemberAvatar key={item.id} item={item} size={size} overlap={overlap} />
			))}
		</span>
	);
}

export function SuiteCard({
	suite,
	open,
	compact = false,
	onToggle,
	onQuick,
}: Readonly<{
	suite: SuiteGroup;
	open: boolean;
	compact?: boolean;
	onToggle: () => void;
	onQuick: () => void;
}>) {
	const { t } = useTranslation("common");
	const text = useSuiteText(suite);
	const press = useQuickPress({ onActivate: onToggle, onQuick });
	const names = suite.items.map((item) => item.name).filter(Boolean);
	const memberNames =
		names.length > 2
			? t("libraryNamesAndMore", "{{names}} +{{more}}", {
					names: names.slice(0, 2).join(", "),
					more: names.length - 2,
				})
			: names.join(", ");

	return (
		<div className={cn("relative min-w-0", compact ? "pt-2.5" : "pt-3")}>
			<span
				aria-hidden="true"
				className="absolute inset-x-6 top-0 h-6 rounded-t-2xl bg-foreground/[0.14]"
			/>
			<span
				aria-hidden="true"
				className="absolute inset-x-3 top-1.5 h-6 rounded-t-[18px] bg-foreground/[0.08]"
			/>
			<button
				type="button"
				aria-expanded={open}
				aria-label={
					open
						? t("libraryCloseSuite", "Close {{name}} suite", {
								name: text.name,
							})
						: t("libraryOpenSuite", "Open {{name}} suite", { name: text.name })
				}
				{...press}
				className={cn(
					CARD_SURFACE,
					"flex flex-col",
					compact ? "rounded-[18px] p-[5px]" : "rounded-[20px] p-1.5",
					open &&
						"border-foreground shadow-[0_0_0_1px_var(--foreground),0_22px_44px_-16px_rgb(0_0_0/0.28)] hover:border-foreground",
				)}
			>
				<SuiteSurface
					className={cn(
						"flex items-center justify-center",
						compact ? "h-[112px] rounded-[13px]" : "h-[120px] rounded-[14px]",
					)}
				>
					<MemberStack
						items={suite.items}
						size={compact ? 44 : 52}
						overlap={compact ? 10 : 12}
					/>
				</SuiteSurface>
				<span
					className={cn(
						"flex flex-col",
						compact ? "px-2 pb-1.5 pt-3" : "px-3 pb-2 pt-3.5",
					)}
				>
					<span className="text-[11px] font-semibold uppercase tracking-[0.07em] text-[color-mix(in_oklch,var(--primary)_72%,black)] dark:text-primary">
						{text.kicker}
					</span>
					<span
						className={cn(
							"mt-1 flex items-center gap-1.5 font-semibold tracking-[-0.012em]",
							compact ? "text-sm" : "text-[15.5px]",
						)}
					>
						<span className="truncate">{text.name}</span>
						<ChevronDown
							className={cn(
								"h-4 w-4 shrink-0 text-muted-foreground transition-transform duration-300 ease-[cubic-bezier(.2,.8,.2,1)]",
								open && "rotate-180",
							)}
						/>
					</span>
					<span className="mt-[3px] truncate text-[12.5px] text-muted-foreground">
						{text.meta}
					</span>
					{!compact && (
						<>
							<span className="mb-2.5 mt-3 h-px bg-border/60" />
							<span className="truncate text-[12.5px] text-muted-foreground">
								{memberNames}
							</span>
						</>
					)}
				</span>
			</button>
		</div>
	);
}

interface SuiteActionsProps {
	settingsHref: string;
	canManage: boolean;
}

function SuiteActions({
	settingsHref,
	canManage,
	variant,
}: Readonly<SuiteActionsProps & { variant: "side" | "sheet" }>) {
	const { t } = useTranslation("common");
	const sheet = variant === "sheet";
	return (
		<div className={cn("flex gap-2", sheet && "grid grid-cols-2 gap-2.5")}>
			<Link
				href={settingsHref}
				className={cn(
					"inline-flex items-center justify-center rounded-[10px] px-[15px] text-[13px] font-semibold transition-colors",
					sheet
						? "h-[46px] rounded-xl bg-foreground text-sm text-background hover:bg-foreground/90"
						: "h-[38px] bg-white text-neutral-900 hover:bg-white/90",
				)}
			>
				{t("librarySuiteSettings", "Suite settings")}
			</Link>
			{canManage && (
				<Link
					href={settingsHref}
					className={cn(
						"inline-flex items-center justify-center gap-1.5 rounded-[10px] px-[15px] text-[13px] font-semibold transition-colors",
						sheet
							? "h-[46px] rounded-xl border border-border bg-card text-sm text-foreground hover:bg-muted"
							: "h-[38px] border border-white/30 bg-white/5 text-white hover:bg-white/10",
					)}
				>
					{t("libraryAddApp", "Add app")}
				</Link>
			)}
		</div>
	);
}

/**
 * The open suite, spanning the row under its card. A notch points back at the
 * card; it takes the side panel's colour when it sits over the panel.
 */
export function SuiteDrawer({
	suite,
	column,
	columns,
	gridWidth,
	settingsHref,
	canManage,
	onClose,
	renderMember,
}: Readonly<
	SuiteActionsProps & {
		suite: SuiteGroup;
		column: number;
		columns: number;
		gridWidth: number;
		onClose: () => void;
		renderMember: (item: LibraryItem, primary: boolean) => ReactNode;
	}
>) {
	const { t } = useTranslation("common");
	const text = useSuiteText(suite);
	const stacked = gridWidth < STACK_BELOW;
	const notch = notchOffset(column, columns, gridWidth, GRID_GAP);
	const overSide = stacked || notch + NOTCH_SIZE < SIDE_WIDTH;
	const primary = new Set(
		suite.group.members
			.filter((member) => member.kind === "PRIMARY")
			.map((member) => member.app_id),
	);

	return (
		<section
			aria-label={text.name}
			className="relative mt-1 animate-in fade-in-0 slide-in-from-top-2 duration-300 motion-reduce:animate-none"
		>
			<span
				aria-hidden="true"
				className={cn(
					"absolute -top-2 z-10 h-[18px] w-[18px] rotate-45 rounded-[3px] border",
					overSide
						? cn(SUITE_BG, SUITE_BORDER)
						: "border-foreground/[0.08] bg-card",
				)}
				style={{ left: notch }}
			/>
			<div
				className={cn(
					"relative flex overflow-hidden rounded-3xl border border-foreground/[0.08] bg-card shadow-[0_2px_4px_rgb(0_0_0/0.03),0_24px_48px_-20px_rgb(0_0_0/0.22)]",
					stacked && "flex-col",
				)}
			>
				<SuiteSurface
					as="div"
					className={cn(
						"flex shrink-0 flex-col gap-3.5 p-6 text-white",
						!stacked && "w-[300px]",
					)}
				>
					<span className="relative grid h-11 w-11 place-items-center rounded-[13px] border border-white/15 bg-white/10">
						<Layers className="h-[21px] w-[21px]" strokeWidth={1.8} />
					</span>
					<div className="relative">
						<h3 className="m-0 text-[26px] font-bold tracking-[-0.02em]">
							{text.name}
						</h3>
						<div className="mt-1 text-[13px] text-white/80">{text.sub}</div>
					</div>
					<p className="relative m-0 text-[13px] leading-normal text-white/80">
						{text.description}
					</p>
					<div className="relative mt-auto">
						<SuiteActions
							settingsHref={settingsHref}
							canManage={canManage}
							variant="side"
						/>
					</div>
				</SuiteSurface>
				<div className="min-w-0 flex-1 pb-5 pl-5 pr-[18px] pt-4">
					<div className="mb-3 flex min-h-8 items-center gap-2.5">
						<span className="text-xs font-semibold uppercase tracking-[0.08em] text-muted-foreground">
							{text.appsIn}
						</span>
						<button
							type="button"
							onClick={onClose}
							aria-label={t("libraryCloseSuite", "Close {{name}} suite", {
								name: text.name,
							})}
							className="ml-auto grid h-8 w-8 place-items-center rounded-full text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
						>
							<X className="h-4 w-4" />
						</button>
					</div>
					<div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3.5">
						{suite.items.map((item) => (
							<div key={item.id} className="min-w-0">
								{renderMember(item, primary.has(item.id))}
							</div>
						))}
						{canManage && (
							<Link
								href={settingsHref}
								className="flex min-h-[266px] flex-col items-center justify-center gap-2.5 rounded-[20px] border-[1.5px] border-dashed border-border bg-muted/30 text-[13px] font-semibold text-muted-foreground transition-colors hover:border-foreground/30 hover:text-foreground"
							>
								<span className="grid h-10 w-10 place-items-center rounded-full border border-border bg-card">
									<Plus className="h-[18px] w-[18px]" />
								</span>
								{t("libraryAddAppToSuite", "Add an app to this suite")}
							</Link>
						)}
					</div>
				</div>
			</div>
		</section>
	);
}

/** Phone: the suite opens as a near-full-height sheet with its members as rows. */
export function SuiteSheet({
	suite,
	open,
	onOpenChange,
	settingsHref,
	canManage,
	renderMember,
}: Readonly<
	SuiteActionsProps & {
		suite: SuiteGroup | null;
		open: boolean;
		onOpenChange: (open: boolean) => void;
		renderMember: (item: LibraryItem, primary: boolean) => ReactNode;
	}
>) {
	return (
		<Sheet open={open} onOpenChange={onOpenChange}>
			<SheetContent
				side="bottom"
				onOpenAutoFocus={focusPanel}
				className="top-11 gap-0 rounded-t-[28px] border-0 bg-background outline-none [&>button:last-child]:hidden"
			>
				{suite && (
					<SuiteSheetBody
						suite={suite}
						settingsHref={settingsHref}
						canManage={canManage}
						renderMember={renderMember}
					/>
				)}
			</SheetContent>
		</Sheet>
	);
}

function SuiteSheetBody({
	suite,
	settingsHref,
	canManage,
	renderMember,
}: Readonly<
	SuiteActionsProps & {
		suite: SuiteGroup;
		renderMember: (item: LibraryItem, primary: boolean) => ReactNode;
	}
>) {
	const { t } = useTranslation("common");
	const text = useSuiteText(suite);
	const primary = new Set(
		suite.group.members
			.filter((member) => member.kind === "PRIMARY")
			.map((member) => member.app_id),
	);
	return (
		<div className="flex h-full min-h-0 flex-col">
			<span
				aria-hidden="true"
				className="mx-auto my-2 block h-[5px] w-[38px] rounded-full bg-border"
			/>
			<SuiteSurface
				as="div"
				className="mx-3 shrink-0 rounded-[22px] p-[18px] text-white"
			>
				<SheetClose
					aria-label={t("libraryCloseSuite", "Close {{name}} suite", {
						name: text.name,
					})}
					className="absolute right-3 top-3 z-10 grid h-9 w-9 place-items-center rounded-full border border-white/20 bg-white/10 text-white"
				>
					<X className="h-4 w-4" />
				</SheetClose>
				<MemberStack items={suite.items} size={50} overlap={10} />
				<SheetTitle className="relative mt-4 text-[28px] font-bold tracking-[-0.025em] text-white">
					{text.name}
				</SheetTitle>
				<SheetDescription className="relative mt-1 text-[13px] text-white/80">
					{text.sub}
				</SheetDescription>
			</SuiteSurface>
			<div className="min-h-0 flex-1 overflow-auto px-4 pb-6 pt-4">
				<p className="m-0 text-[13.5px] leading-normal text-muted-foreground">
					{text.description}
				</p>
				<div className="mt-3.5">
					<SuiteActions
						settingsHref={settingsHref}
						canManage={canManage}
						variant="sheet"
					/>
				</div>
				<div className="mb-2.5 mt-[22px] text-xs font-semibold uppercase tracking-[0.08em] text-muted-foreground">
					{text.appsIn}
				</div>
				<div className="flex flex-col gap-2.5">
					{suite.items.map((item) => (
						<div key={item.id}>{renderMember(item, primary.has(item.id))}</div>
					))}
				</div>
				<p className="mt-[18px] text-center text-xs text-muted-foreground">
					{t(
						"libraryTapHint",
						"Tap to open · press and hold for quick settings",
					)}
				</p>
			</div>
		</div>
	);
}
