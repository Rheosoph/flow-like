"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ArrowUpRight,
	ChevronRight,
	Globe,
	Heart,
	Layers,
	Pin,
	SlidersHorizontal,
} from "lucide-react";
import Link from "next/link";
import { useCallback, useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { useAppPermissions } from "../../hooks/use-app-permissions";
import { useDeveloperMode } from "../../hooks/use-developer-mode";
import { useInvalidateInvoke } from "../../hooks/use-invoke";
import { useAppCategoryLabel } from "../../lib/app-category";
import {
	CONFIG_ROUTES,
	type INavigationItem,
	buildNavigationItems,
	configHref,
	resolveNavigationItems,
} from "../../lib/config-nav";
import { RolePermissions } from "../../lib/permission/role-permission";
import type { IAppCategory } from "../../lib/schema/app/app-search-query";
import { cn } from "../../lib/utils";
import { useBackend } from "../../state/backend-state";
import {
	VISIBILITY_META,
	fromWireVisibility,
} from "../settings/visibility-status/visibility-meta";
import { AppCategorySelect } from "../ui/app-category-select";
import { Button } from "../ui/button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogTitle,
} from "../ui/dialog";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import { Sheet, SheetContent, SheetDescription, SheetTitle } from "../ui/sheet";
import { Switch } from "../ui/switch";
import { Textarea } from "../ui/textarea";
import { LibraryIconTile } from "./library-card";
import type { SuiteGroup } from "./library-layout";
import { MemberStack, focusPanel, suiteName } from "./library-suite";
import type { LibraryItem } from "./library-types";

export type QuickTarget =
	| { kind: "app"; item: LibraryItem }
	| { kind: "suite"; suite: SuiteGroup };

export interface LibraryPrefs {
	pinned: boolean;
	favorite: boolean;
}

export interface QuickSettingsProps {
	target: QuickTarget | null;
	mobile: boolean;
	prefsOf: (appId: string) => LibraryPrefs;
	onPrefsChange: (appId: string, prefs: LibraryPrefs) => Promise<void>;
	onOpenChange: (open: boolean) => void;
	onSaved: () => Promise<void>;
}

/** Sections a quick surface may jump to, in display order. Locked ones are left out. */
const JUMP_HREFS = [
	"/library/config/team",
	"/library/config/pages",
	"/library/config/flows",
	"/library/config/storage",
	"/library/config/templates",
	"/library/config/analytics",
] as const;

/** A config section for one app; nav hrefs are not all `CONFIG_ROUTES`. */
function sectionHref(href: string, appId: string): string {
	return `${href}?id=${appId}`;
}

export function suiteSettingsHref(suite: SuiteGroup): string {
	return sectionHref("/library/config/suites", suite.group.owner_app_id);
}

function useJumpTargets(item: LibraryItem | null): INavigationItem[] {
	const { t } = useTranslation("common");
	const { developerMode } = useDeveloperMode();
	const permissions = useAppPermissions(item?.id);
	return useMemo(() => {
		if (!item) return [];
		const resolved = resolveNavigationItems(buildNavigationItems(t), {
			visibility: item.app.visibility,
			developerMode,
			isPaid: (item.app.price ?? 0) > 0,
			can: permissions.can,
			permissionLockReason: (nav) => nav.description,
		}).filter((nav) => !nav.lock);
		return JUMP_HREFS.flatMap((href) => {
			const nav = resolved.find((candidate) => candidate.href === href);
			return nav ? [nav] : [];
		});
	}, [item, t, developerMode, permissions.can]);
}

export function QuickSettings(props: Readonly<QuickSettingsProps>) {
	const open = props.target !== null;
	if (props.mobile) {
		return (
			<Sheet open={open} onOpenChange={props.onOpenChange}>
				<SheetContent
					side="bottom"
					onOpenAutoFocus={focusPanel}
					className="inset-x-2 bottom-2 gap-0 rounded-[28px] border-0 bg-card px-4 pb-4 pt-2 outline-none [&>button:last-child]:hidden"
				>
					{props.target && <QuickSheetBody {...props} target={props.target} />}
				</SheetContent>
			</Sheet>
		);
	}
	return (
		<Dialog open={open} onOpenChange={props.onOpenChange}>
			<DialogContent
				onOpenAutoFocus={focusPanel}
				className="gap-0 overflow-hidden rounded-3xl bg-card p-0 outline-none sm:max-w-[720px]"
			>
				{props.target && (
					<QuickDialogBody
						key={
							props.target.kind === "app"
								? props.target.item.id
								: props.target.suite.group.id
						}
						{...props}
						target={props.target}
					/>
				)}
			</DialogContent>
		</Dialog>
	);
}

interface Draft {
	name: string;
	description: string;
	category: IAppCategory | null;
	prefs: LibraryPrefs;
}

function initialDraft(
	target: QuickTarget,
	prefsOf: (appId: string) => LibraryPrefs,
): Draft {
	if (target.kind === "app") {
		return {
			name: target.item.name ?? "",
			description: target.item.description ?? "",
			category: (target.item.app.primary_category as IAppCategory) ?? null,
			prefs: prefsOf(target.item.id),
		};
	}
	return {
		name: target.suite.group.name ?? "",
		description: target.suite.group.description ?? "",
		category: null,
		prefs: { pinned: false, favorite: false },
	};
}

/** Who may edit what: meta needs WriteMeta, the category Owner, a suite Admin on its anchor. */
function useQuickGates(target: QuickTarget) {
	const appId =
		target.kind === "app" ? target.item.id : target.suite.group.owner_app_id;
	const permissions = useAppPermissions(appId);
	const ready = !permissions.isLoading;
	if (target.kind === "suite") {
		const canSuite = ready && permissions.can(RolePermissions.Admin);
		return { ready, canMeta: canSuite, canCategory: false };
	}
	return {
		ready,
		canMeta: ready && permissions.can(RolePermissions.WriteMeta),
		canCategory: ready && permissions.can(RolePermissions.Owner),
	};
}

function useQuickSave(
	target: QuickTarget,
	initial: Draft,
	gates: ReturnType<typeof useQuickGates>,
	props: Pick<QuickSettingsProps, "onPrefsChange" | "onSaved">,
) {
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	const { t } = useTranslation("common");
	const [saving, setSaving] = useState(false);

	const save = useCallback(
		async (draft: Draft): Promise<boolean> => {
			const name = draft.name.trim();
			if (!name) return false;
			const description = draft.description.trim();
			const textChanged =
				name !== initial.name.trim() ||
				description !== initial.description.trim();
			setSaving(true);
			try {
				if (target.kind === "suite") {
					if (textChanged && gates.canMeta) {
						await backend.teamState.updateGroup(
							target.suite.group.owner_app_id,
							target.suite.group.id,
							{ name, description },
						);
						await invalidate(backend.appState.getMyGroups, []);
					}
				} else {
					const appId = target.item.id;
					if (textChanged && gates.canMeta) {
						const server = await backend.appState.getAppMeta(appId);
						await backend.appState.pushAppMeta(appId, {
							...server,
							name,
							description,
						});
						await invalidate(backend.appState.getAppMeta, [appId]);
					}
					if (draft.category !== initial.category && gates.canCategory) {
						const server = await backend.appState.getApp(appId);
						await backend.appState.updateApp({
							...server,
							primary_category: draft.category,
						});
						await invalidate(backend.appState.getApp, [appId]);
					}
					if (
						draft.prefs.pinned !== initial.prefs.pinned ||
						draft.prefs.favorite !== initial.prefs.favorite
					) {
						await props.onPrefsChange(appId, draft.prefs);
					}
				}
				await props.onSaved();
				return true;
			} catch (error) {
				toast.error(
					error instanceof Error
						? error.message
						: t("libraryCouldNotSave", "Could not save the changes"),
				);
				return false;
			} finally {
				setSaving(false);
			}
		},
		[backend, gates, initial, invalidate, props, t, target],
	);

	return { save, saving };
}

function QuickDialogBody({
	target,
	prefsOf,
	onPrefsChange,
	onOpenChange,
	onSaved,
}: Readonly<QuickSettingsProps & { target: QuickTarget }>) {
	const { t } = useTranslation("common");
	const initial = useMemo(
		() => initialDraft(target, prefsOf),
		[target, prefsOf],
	);
	const [draft, setDraft] = useState(initial);
	const gates = useQuickGates(target);
	const { save, saving } = useQuickSave(target, initial, gates, {
		onPrefsChange,
		onSaved,
	});
	const isApp = target.kind === "app";
	const item = isApp ? target.item : null;
	const jumps = useJumpTargets(item);
	const name = isApp
		? item?.name || t("untitledApp", "Untitled app")
		: suiteName(target.suite, t("untitledSuite", "Untitled suite"));
	const visibility = fromWireVisibility(
		isApp ? target.item.app.visibility : target.suite.group.visibility,
	);
	const fullSettingsHref = isApp
		? configHref(CONFIG_ROUTES.dashboard, target.item.id)
		: suiteSettingsHref(target.suite);
	const accessHref = isApp
		? configHref(CONFIG_ROUTES.settings, target.item.id, "access")
		: suiteSettingsHref(target.suite);
	const dirty =
		draft.name.trim() !== initial.name.trim() ||
		draft.description.trim() !== initial.description.trim() ||
		draft.category !== initial.category ||
		draft.prefs.pinned !== initial.prefs.pinned ||
		draft.prefs.favorite !== initial.prefs.favorite;
	const canSave = dirty && draft.name.trim().length > 0 && !saving;

	const submit = async (event: React.FormEvent) => {
		event.preventDefault();
		if (!canSave) return;
		if (await save(draft)) {
			toast.success(t("librarySaved", "Saved"));
			onOpenChange(false);
		}
	};

	return (
		<form onSubmit={submit} className="flex min-h-0 flex-col">
			<header className="flex items-center gap-3.5 border-b border-border/60 px-6 pb-4 pt-5">
				{isApp ? (
					<LibraryIconTile item={target.item} size={48} ring={0} />
				) : (
					<span className="grid h-12 w-12 shrink-0 place-items-center rounded-[14px] bg-foreground text-background">
						<Layers className="h-5 w-5" />
					</span>
				)}
				<div className="min-w-0 pr-8">
					<div className="text-[11px] font-semibold uppercase tracking-[0.08em] text-muted-foreground">
						{isApp
							? t("libraryQuickSettings", "Quick settings")
							: t("librarySuiteQuickSettings", "Suite quick settings")}
					</div>
					<DialogTitle className="truncate text-lg font-semibold tracking-[-0.01em]">
						{name}
					</DialogTitle>
					<DialogDescription className="sr-only">
						{t(
							"libraryQuickSettingsDescription",
							"Edit the basics without leaving your library.",
						)}
					</DialogDescription>
				</div>
			</header>

			<div className="grid gap-6 overflow-y-auto px-6 py-5 md:grid-cols-2">
				<div className="flex flex-col gap-4">
					<Field id="quick-name" label={t("libraryNameLabel", "Name")}>
						<Input
							id="quick-name"
							value={draft.name}
							disabled={!gates.canMeta}
							onChange={(event) =>
								setDraft((d) => ({ ...d, name: event.target.value }))
							}
							className="h-10 rounded-xl"
						/>
					</Field>
					<Field
						id="quick-description"
						label={t("libraryDescriptionLabel", "Description")}
					>
						<Textarea
							id="quick-description"
							value={draft.description}
							disabled={!gates.canMeta}
							rows={4}
							onChange={(event) =>
								setDraft((d) => ({ ...d, description: event.target.value }))
							}
							className="resize-none rounded-xl"
						/>
					</Field>
					{isApp && (
						<Field id="quick-category" label={t("category", "Category")}>
							<AppCategorySelect
								id="quick-category"
								label={t("category", "Category")}
								value={draft.category}
								disabled={!gates.canCategory}
								onValueChange={(category) =>
									setDraft((d) => ({ ...d, category }))
								}
							/>
						</Field>
					)}
					{gates.ready && !gates.canMeta && (
						<p className="text-xs text-muted-foreground">
							{isApp
								? t(
										"libraryNoMetaPermission",
										"Your role can't edit this app's name or description.",
									)
								: t(
										"libraryNoSuitePermission",
										"Only admins of the suite's main app can edit it.",
									)}
						</p>
					)}
				</div>

				<div className="flex flex-col gap-5">
					<VisibilityRow visibility={visibility} href={accessHref} />
					{isApp && (
						<div>
							<div className="mb-2 text-xs font-semibold uppercase tracking-[0.08em] text-muted-foreground">
								{t("libraryInYourLibrary", "In your library")}
							</div>
							<div className="divide-y divide-border/60 overflow-hidden rounded-2xl border border-border/60">
								<ToggleRow
									id="quick-pinned"
									icon={Pin}
									label={t("libraryPinToTop", "Pin to top")}
									checked={draft.prefs.pinned}
									onChange={(pinned) =>
										setDraft((d) => ({ ...d, prefs: { ...d.prefs, pinned } }))
									}
								/>
								<ToggleRow
									id="quick-favorite"
									icon={Heart}
									label={t("libraryFavorite", "Favorite")}
									checked={draft.prefs.favorite}
									onChange={(favorite) =>
										setDraft((d) => ({
											...d,
											prefs: { ...d.prefs, favorite },
										}))
									}
								/>
							</div>
						</div>
					)}
				</div>

				{jumps.length > 0 && (
					<div className="md:col-span-2">
						<div className="mb-2 text-xs font-semibold uppercase tracking-[0.08em] text-muted-foreground">
							{t("libraryJumpTo", "Jump to")}
						</div>
						<div className="flex flex-wrap gap-2">
							{jumps.map((nav) => (
								<Link
									key={nav.href}
									href={sectionHref(nav.href, item?.id ?? "")}
									className="inline-flex h-8 items-center gap-1.5 rounded-full border border-border bg-background px-3 text-[13px] font-medium transition-colors hover:border-foreground/30 hover:bg-muted"
								>
									<nav.icon className="h-3.5 w-3.5 text-muted-foreground" />
									{nav.label}
								</Link>
							))}
						</div>
					</div>
				)}
			</div>

			<footer className="flex items-center gap-2 border-t border-border/60 px-6 py-4">
				<Link
					href={fullSettingsHref}
					className="inline-flex items-center gap-1 text-[13px] font-semibold text-foreground underline-offset-4 hover:underline"
				>
					{isApp
						? t("libraryOpenFullSettings", "Open full settings")
						: t("librarySuiteSettings", "Suite settings")}
					<ArrowUpRight className="h-3.5 w-3.5" />
				</Link>
				<div className="ml-auto flex gap-2">
					<Button
						type="button"
						variant="ghost"
						className="rounded-full"
						onClick={() => onOpenChange(false)}
					>
						{t("cancel", "Cancel")}
					</Button>
					<Button
						type="submit"
						disabled={!canSave}
						className="rounded-full bg-foreground px-5 text-background hover:bg-foreground/90"
					>
						{t("saveChanges", "Save changes")}
					</Button>
				</div>
			</footer>
		</form>
	);
}

function Field({
	id,
	label,
	children,
}: Readonly<{ id: string; label: string; children: React.ReactNode }>) {
	return (
		<div className="flex flex-col gap-1.5">
			<Label htmlFor={id} className="text-[13px] font-medium">
				{label}
			</Label>
			{children}
		</div>
	);
}

function VisibilityRow({
	visibility,
	href,
}: Readonly<{ visibility: keyof typeof VISIBILITY_META; href: string }>) {
	const { t } = useTranslation("common");
	const meta = VISIBILITY_META[visibility];
	const Icon = meta.BadgeIcon;
	return (
		<div>
			<div className="mb-2 text-xs font-semibold uppercase tracking-[0.08em] text-muted-foreground">
				{t("libraryVisibility", "Visibility")}
			</div>
			<Link
				href={href}
				className="group flex items-center gap-3 rounded-2xl border border-border/60 px-3.5 py-3 transition-colors hover:border-foreground/25 hover:bg-muted/40"
			>
				<span className="grid h-9 w-9 shrink-0 place-items-center rounded-xl bg-muted">
					<Icon className="h-4 w-4" />
				</span>
				<span className="min-w-0 flex-1">
					<span className="block text-sm font-semibold">{meta.title}</span>
					<span className="block truncate text-xs text-muted-foreground">
						{meta.description}
					</span>
				</span>
				<span className="text-xs font-semibold text-muted-foreground group-hover:text-foreground">
					{t("libraryChange", "Change")}
				</span>
			</Link>
		</div>
	);
}

function ToggleRow({
	id,
	icon: Icon,
	label,
	checked,
	onChange,
}: Readonly<{
	id: string;
	icon: typeof Pin;
	label: string;
	checked: boolean;
	onChange: (checked: boolean) => void;
}>) {
	return (
		<div className="flex items-center gap-3 px-3.5 py-3">
			<Icon className="h-4 w-4 text-muted-foreground" />
			<Label htmlFor={id} className="flex-1 cursor-pointer text-sm font-normal">
				{label}
			</Label>
			<Switch id={id} checked={checked} onCheckedChange={onChange} />
		</div>
	);
}

/** Phone: toggles apply at once; everything else is a link into settings. */
function QuickSheetBody({
	target,
	prefsOf,
	onPrefsChange,
	onOpenChange,
}: Readonly<QuickSettingsProps & { target: QuickTarget }>) {
	const { t } = useTranslation("common");
	const categoryLabel = useAppCategoryLabel();
	const isApp = target.kind === "app";
	const item = isApp ? target.item : null;
	const jumps = useJumpTargets(item);
	const [prefs, setPrefs] = useState<LibraryPrefs>(() =>
		item ? prefsOf(item.id) : { pinned: false, favorite: false },
	);
	useEffect(() => {
		if (item) setPrefs(prefsOf(item.id));
	}, [item, prefsOf]);

	const flip = async (next: LibraryPrefs) => {
		if (!item) return;
		const previous = prefs;
		setPrefs(next);
		try {
			await onPrefsChange(item.id, next);
		} catch (error) {
			setPrefs(previous);
			toast.error(
				error instanceof Error
					? error.message
					: t("libraryCouldNotSave", "Could not save the changes"),
			);
		}
	};

	const name = isApp
		? item?.name || t("untitledApp", "Untitled app")
		: suiteName(target.suite, t("untitledSuite", "Untitled suite"));
	const visibility =
		VISIBILITY_META[
			fromWireVisibility(
				isApp ? target.item.app.visibility : target.suite.group.visibility,
			)
		].badgeLabel;
	const sub = isApp
		? `${visibility} · ${categoryLabel(target.item.app.primary_category)}`
		: `${visibility} · ${t("librarySuite", "Suite")}`;

	const links = isApp
		? [
				{
					href: configHref(CONFIG_ROUTES.listing, target.item.id, "basics"),
					label: t("libraryGeneral", "General"),
					icon: SlidersHorizontal,
				},
				{
					href: configHref(CONFIG_ROUTES.settings, target.item.id, "access"),
					label: t("libraryVisibility", "Visibility"),
					icon: Globe,
				},
				...jumps.slice(0, 2).map((nav) => ({
					href: sectionHref(nav.href, target.item.id),
					label: nav.label,
					icon: nav.icon,
				})),
			]
		: [];
	const fullHref = isApp
		? configHref(CONFIG_ROUTES.dashboard, target.item.id)
		: suiteSettingsHref(target.suite);

	return (
		<div className="flex flex-col">
			<span
				aria-hidden="true"
				className="mx-auto mb-3.5 block h-[5px] w-[38px] rounded-full bg-border"
			/>
			<div className="flex items-center gap-3">
				{isApp ? (
					<LibraryIconTile item={target.item} size={48} ring={0} />
				) : (
					<span className="flex h-12 items-center">
						<MemberStack items={target.suite.items} size={40} overlap={8} />
					</span>
				)}
				<div className="min-w-0">
					<SheetTitle className="truncate text-base font-semibold tracking-[-0.01em]">
						{name}
					</SheetTitle>
					<SheetDescription className="truncate text-[12.5px]">
						{sub}
					</SheetDescription>
				</div>
			</div>

			{isApp && (
				<div className="mt-4 grid grid-cols-2 gap-2">
					<SheetToggle
						icon={Pin}
						label={t("libraryPin", "Pin")}
						on={prefs.pinned}
						onClick={() => flip({ ...prefs, pinned: !prefs.pinned })}
					/>
					<SheetToggle
						icon={Heart}
						label={t("libraryFavorite", "Favorite")}
						on={prefs.favorite}
						onClick={() => flip({ ...prefs, favorite: !prefs.favorite })}
					/>
				</div>
			)}

			{links.length > 0 && (
				<div className="mt-3 flex flex-col overflow-hidden rounded-2xl border border-border/60 bg-muted/30">
					{links.map((link) => (
						<Link
							key={link.href}
							href={link.href}
							onClick={() => onOpenChange(false)}
							className="flex h-12 items-center gap-3 border-b border-border/60 px-3.5 text-[14.5px] last:border-b-0 active:bg-muted"
						>
							<link.icon className="h-[17px] w-[17px] text-muted-foreground" />
							<span className="flex-1">{link.label}</span>
							<ChevronRight className="h-4 w-4 text-muted-foreground" />
						</Link>
					))}
				</div>
			)}

			<Link
				href={fullHref}
				onClick={() => onOpenChange(false)}
				className="mt-3 grid h-12 place-items-center rounded-[14px] bg-foreground text-[14.5px] font-semibold text-background"
			>
				{isApp
					? t("libraryOpenFullSettings", "Open full settings")
					: t("librarySuiteSettings", "Suite settings")}
			</Link>
		</div>
	);
}

function SheetToggle({
	icon: Icon,
	label,
	on,
	onClick,
}: Readonly<{
	icon: typeof Pin;
	label: string;
	on: boolean;
	onClick: () => void;
}>) {
	return (
		<button
			type="button"
			aria-pressed={on}
			onClick={onClick}
			className={cn(
				"flex h-[46px] items-center justify-center gap-2 rounded-xl border text-sm font-medium transition-colors",
				on
					? "border-foreground bg-foreground text-background"
					: "border-border bg-card text-foreground",
			)}
		>
			<Icon className={cn("h-4 w-4", on && "fill-current")} />
			{label}
		</button>
	);
}
