"use client";

import { useTranslation } from "@flow-like/locales";
import { ExternalLinkIcon, ImageIcon, SparklesIcon, XIcon } from "lucide-react";
import Link from "next/link";
import { useSearchParams } from "next/navigation";
import type { ReactNode } from "react";
import { useCallback, useMemo, useState } from "react";
import { toast } from "sonner";
import { useInvalidateInvoke, useInvoke } from "../../../hooks";
import type { IMetadata } from "../../../lib";
import { IAppCategory, IAppVisibility, RolePermissions } from "../../../lib";
import { appTypeMeta, detectAppType } from "../../../lib/app-type";
import { plainTextFromRichContent } from "../../../lib/plate-text";
import { asArray, isRecord } from "../../../lib/response-shape";
import { boardListing } from "../../../lib/schema/flow/board-summary";
import { cn, sanitizeImageUrl } from "../../../lib/utils";
import { useBackend } from "../../../state/backend-state";
import { AppCategorySelect } from "../../ui/app-category-select";
import { AppTypeMark } from "../../ui/app-type-mark";
import { AppTypeSelect } from "../../ui/app-type-select";
import { Badge } from "../../ui/badge";
import { Button } from "../../ui/button";
import { Card } from "../../ui/card";
import {
	Dialog,
	DialogContent,
	DialogHeader,
	DialogTitle,
} from "../../ui/dialog";
import { Input } from "../../ui/input";
import { Label } from "../../ui/label";
import { Skeleton } from "../../ui/skeleton";
import { TextEditor } from "../../ui/text-editor";
import { Textarea } from "../../ui/textarea";
import {
	useDashboardPermissions,
	useListingChecklist,
} from "../dashboard/use-project-signals";
import { PermissionNotice } from "../permission";
import {
	ShowcaseSaveIndicator,
	ShowcaseSettingsSection,
} from "../showcase/showcase-settings-section";
import { ListingAside } from "./listing-aside";
import {
	type ListingAutosave,
	type ListingPatch,
	useListingAutosave,
} from "./use-listing-autosave";

const MAX_MEDIA_MB = 20;

function ListingSection({
	id,
	title,
	description,
	children,
}: Readonly<{
	id: string;
	title: string;
	description: string;
	children: ReactNode;
}>) {
	return (
		<Card id={id} className="scroll-mt-4 gap-4 px-5 py-5 sm:px-6">
			<div className="space-y-0.5">
				<h2 className="text-base font-semibold">{title}</h2>
				<p className="text-sm text-muted-foreground">{description}</p>
			</div>
			{children}
		</Card>
	);
}

function Field({
	id,
	label,
	hint,
	children,
	className,
}: Readonly<{
	id?: string;
	label: string;
	hint?: ReactNode;
	children: ReactNode;
	className?: string;
}>) {
	return (
		<div className={cn("space-y-1.5", className)}>
			<Label htmlFor={id}>{label}</Label>
			{children}
			{hint && <p className="text-xs text-muted-foreground">{hint}</p>}
		</div>
	);
}

function useMediaUpload(
	appId: string,
	enabled: boolean,
	onUploaded: () => Promise<void> | void,
) {
	const { t } = useTranslation("settings");
	const backend = useBackend();
	return useCallback(
		(type: "thumbnail" | "icon") => {
			if (!enabled) return;
			const input = document.createElement("input");
			input.type = "file";
			input.accept = "image/jpeg,image/jpg,image/png,image/webp";
			input.onchange = async (event) => {
				const file = (event.target as HTMLInputElement).files?.[0];
				if (!file) return;
				if (file.size > MAX_MEDIA_MB * 1024 * 1024) {
					toast.error(
						t("listingPage.fileTooLarge", "File too large (max {{max}} MB).", {
							max: MAX_MEDIA_MB,
						}),
					);
					return;
				}
				const label =
					type === "thumbnail"
						? t("listingPage.banner", "Banner")
						: t("listingPage.icon", "Icon");
				const loading = toast.loading(
					t("listingPage.uploading", "Uploading {{what}}…", { what: label }),
				);
				try {
					await backend.appState.pushAppMedia(appId, type, file);
					await onUploaded();
					toast.success(t("valUploaded", "{{val}} uploaded", { val: label }), {
						id: loading,
					});
				} catch (error) {
					toast.error(
						error instanceof Error
							? error.message
							: t("uploadFailed", "Upload failed"),
						{ id: loading },
					);
				}
			};
			input.click();
		},
		[appId, enabled, backend.appState, onUploaded, t],
	);
}

function useSuggestedType(appId: string, enabled: boolean) {
	const backend = useBackend();
	const boards = useInvoke(
		backend.boardState.getBoardSummaries,
		backend.boardState,
		[appId],
		enabled,
	);
	const events = useInvoke(
		backend.eventState.getEvents,
		backend.eventState,
		[appId],
		enabled,
	);
	const pages = useInvoke(
		backend.pageState.getPages,
		backend.pageState,
		[appId],
		enabled,
	);
	const tables = useInvoke(
		backend.dbState.listTables,
		backend.dbState,
		[appId],
		enabled,
	);
	return useMemo(
		() =>
			enabled
				? detectAppType(
						asArray(boards.data).map(boardListing),
						asArray(events.data),
						asArray(pages.data).length,
						asArray(tables.data).length,
					)
				: null,
		[enabled, boards.data, events.data, pages.data, tables.data],
	);
}

function BasicsSection({
	appId,
	metadata,
	listing,
	canEditMeta,
	canEditApp,
	onMediaChanged,
}: Readonly<{
	appId: string;
	metadata: IMetadata;
	listing: ListingAutosave;
	canEditMeta: boolean;
	canEditApp: boolean;
	onMediaChanged: () => Promise<void> | void;
}>) {
	const { t } = useTranslation("settings");
	const { draftApp, draftMetadata, edit, commit } = listing;
	const [descriptionOpen, setDescriptionOpen] = useState(false);
	const [descriptionDraft, setDescriptionDraft] = useState("");
	const upload = useMediaUpload(appId, canEditMeta, onMediaChanged);
	const suggestedType = useSuggestedType(
		appId,
		canEditApp && !!draftApp && !draftApp.app_type,
	);
	const descriptionPreview = useMemo(
		() =>
			plainTextFromRichContent(draftMetadata?.long_description ?? "")
				.trim()
				.substring(0, 280),
		[draftMetadata?.long_description],
	);

	if (!draftApp || !draftMetadata) return null;
	const nameBlank = draftMetadata.name.trim().length === 0;
	const banner = metadata.thumbnail
		? sanitizeImageUrl(metadata.thumbnail, "")
		: "";

	return (
		<ListingSection
			id="basics"
			title={t("listingPage.basics", "Basics")}
			description={t(
				"listingPage.basicsDescription",
				"Everyone who sees the app sees these, in the library too.",
			)}
		>
			{!canEditMeta ? (
				<PermissionNotice
					tone="readOnly"
					title={t("identityIsReadonly", "Identity is read-only")}
					description={t(
						"yourRoleCannotChangeThisProjectsNameSummaryDescriptionOrArtwork",
						"Your role cannot change this project's name, summary, description or artwork.",
					)}
					missing={[RolePermissions.WriteMeta]}
				/>
			) : (
				!canEditApp && (
					<PermissionNotice
						tone="readOnly"
						title={t("theAppTypeIsReadonly", "The app type is read-only")}
						description={t(
							"theAppTypeIsPartOfTheProjectRecordAndOnlyAnOwnerCanChangeIt",
							"The app type is part of the project record, so only an owner can change it.",
						)}
						missing={[RolePermissions.Owner]}
					/>
				)
			)}

			<div id="listing-media" className="flex flex-col gap-4 sm:flex-row">
				<div className="space-y-1.5">
					<Label>{t("listingPage.icon", "Icon")}</Label>
					<button
						type="button"
						disabled={!canEditMeta}
						onClick={() => upload("icon")}
						aria-label={t("listingPage.replaceIcon", "Replace icon")}
						className="block rounded-2xl transition-opacity hover:opacity-80 disabled:hover:opacity-100"
					>
						<AppTypeMark
							type={draftApp.app_type}
							size={88}
							src={sanitizeImageUrl(
								metadata.icon ?? undefined,
								"/app-logo.webp",
							)}
							fallback={(draftMetadata.name ?? "")
								.substring(0, 2)
								.toUpperCase()}
						/>
					</button>
				</div>
				<div className="min-w-0 flex-1 space-y-1.5">
					<Label>{t("listingPage.banner", "Banner")}</Label>
					<button
						type="button"
						disabled={!canEditMeta}
						onClick={() => upload("thumbnail")}
						className="group relative flex h-[88px] w-full items-center justify-center overflow-hidden rounded-xl border-2 border-dashed bg-muted/30 text-xs text-muted-foreground transition-colors hover:border-primary disabled:hover:border-border"
					>
						{banner ? (
							<img
								src={banner}
								alt=""
								className="absolute inset-0 h-full w-full object-cover"
								draggable={false}
							/>
						) : (
							<span className="flex items-center gap-2">
								<ImageIcon className="size-4" />
								{t(
									"listingPage.uploadBanner",
									"Upload a wide banner for the store page",
								)}
							</span>
						)}
					</button>
				</div>
			</div>

			<div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
				<Field
					id="listing-name"
					label={t("listingPage.name", "Name")}
					hint={
						nameBlank ? (
							<span className="text-destructive">
								{t(
									"listingPage.nameRequired",
									"A name is required. The last saved name is kept.",
								)}
							</span>
						) : undefined
					}
				>
					<Input
						id="listing-name"
						value={draftMetadata.name}
						disabled={!canEditMeta}
						aria-invalid={nameBlank}
						onChange={(event) => edit({ meta: { name: event.target.value } })}
						onBlur={commit}
					/>
				</Field>
				<Field
					id="listing-app-type"
					label={t("appType", "App type")}
					hint={appTypeMeta(draftApp.app_type).description}
				>
					<AppTypeSelect
						id="listing-app-type"
						value={draftApp.app_type}
						disabled={!canEditApp}
						onValueChange={(app_type) => edit({ app: { app_type } }, true)}
					/>
				</Field>
			</div>
			{!draftApp.app_type && suggestedType && canEditApp && (
				<button
					type="button"
					className="flex w-full items-center gap-2 rounded-md border border-dashed border-primary/40 bg-primary/5 px-3 py-2 text-left text-xs transition-colors hover:bg-primary/10"
					onClick={() => edit({ app: { app_type: suggestedType } }, true)}
				>
					<SparklesIcon className="h-3.5 w-3.5 shrink-0 text-primary" />
					<span>
						{t("looksLikeA", "Looks like a")}{" "}
						<span className="font-medium text-foreground">
							{appTypeMeta(suggestedType).label}
						</span>{" "}
						{t(
							"basedOnThisAppsTriggersAndPagesUseThat",
							"based on this app's triggers and pages — use that?",
						)}
					</span>
				</button>
			)}

			<Field
				id="listing-summary"
				label={t("listingPage.summary", "Summary")}
				hint={t(
					"listingPage.summaryHint",
					"One or two sentences, shown under the name.",
				)}
			>
				<Textarea
					id="listing-summary"
					rows={2}
					className="resize-none"
					value={draftMetadata.description}
					disabled={!canEditMeta}
					onChange={(event) =>
						edit({ meta: { description: event.target.value } })
					}
					onBlur={commit}
				/>
			</Field>

			<div id="listing-description" className="space-y-1.5">
				<div className="flex items-center justify-between gap-2">
					<Label>{t("fullDescription", "Full description")}</Label>
					<Button
						variant="outline"
						size="sm"
						disabled={!canEditMeta}
						onClick={() => {
							setDescriptionDraft(draftMetadata.long_description ?? "");
							setDescriptionOpen(true);
						}}
					>
						{t("listingPage.editInMarkdown", "Edit in Markdown")}
					</Button>
				</div>
				<div className="min-h-14 rounded-md border p-3 text-sm text-muted-foreground">
					{descriptionPreview ? (
						<span className="line-clamp-3">{descriptionPreview}</span>
					) : (
						<span className="italic">
							{t(
								"listingPage.noFullDescription",
								"No full description yet. The store page shows the summary instead.",
							)}
						</span>
					)}
				</div>
			</div>

			<Dialog open={descriptionOpen} onOpenChange={setDescriptionOpen}>
				<DialogContent className="flex max-h-svh min-h-svh w-dvw min-w-dvw max-w-dvw flex-col">
					<DialogHeader>
						<DialogTitle>
							{t("fullDescription", "Full description")}
						</DialogTitle>
					</DialogHeader>
					<div className="min-h-0 flex-1 overflow-auto p-2">
						<TextEditor
							appId={appId}
							editable={canEditMeta}
							isMarkdown
							initialContent={
								descriptionDraft ||
								t(
									"noDetailedDescriptionAvailable",
									"*No detailed description available.*",
								)
							}
							onChange={(content: string) => setDescriptionDraft(content)}
						/>
					</div>
					<div className="flex justify-end gap-2">
						<Button variant="outline" onClick={() => setDescriptionOpen(false)}>
							{t("cancel", "Cancel")}
						</Button>
						<Button
							onClick={() => {
								edit({ meta: { long_description: descriptionDraft } }, true);
								setDescriptionOpen(false);
							}}
						>
							{t("done", "Done")}
						</Button>
					</div>
				</DialogContent>
			</Dialog>
		</ListingSection>
	);
}

function TagsField({
	tags,
	disabled,
	onChange,
}: Readonly<{
	tags: string[];
	disabled: boolean;
	onChange: (tags: string[]) => void;
}>) {
	const { t } = useTranslation("settings");
	const [value, setValue] = useState("");
	const add = () => {
		const tag = value.trim();
		setValue("");
		if (!tag || tags.includes(tag)) return;
		onChange([...tags, tag]);
	};
	return (
		<div
			id="listing-tags"
			className="flex min-h-9 flex-wrap items-center gap-1.5 rounded-md border bg-background px-2 py-1.5 focus-within:ring-[3px] focus-within:ring-ring/50"
		>
			{tags.map((tag) => (
				<Badge key={tag} variant="secondary" className="gap-1">
					{tag}
					{!disabled && (
						<button
							type="button"
							onClick={() => onChange(tags.filter((entry) => entry !== tag))}
							aria-label={t("removeTag", "Remove {{tag}}", { tag })}
							className="hover:text-destructive"
						>
							<XIcon className="size-3" />
						</button>
					)}
				</Badge>
			))}
			<input
				value={value}
				disabled={disabled}
				aria-label={t("tags", "Tags")}
				placeholder={t(
					"listingPage.tagsPlaceholder",
					"Add a tag and press Enter",
				)}
				className="min-w-32 flex-1 bg-transparent px-1 text-sm outline-none placeholder:text-muted-foreground"
				onChange={(event) => setValue(event.target.value)}
				onBlur={add}
				onKeyDown={(event) => {
					if (event.key === "Enter" || event.key === ",") {
						event.preventDefault();
						add();
					} else if (event.key === "Backspace" && !value && tags.length > 0) {
						onChange(tags.slice(0, -1));
					}
				}}
			/>
		</div>
	);
}

function DiscoverySection({
	listing,
	canEditMeta,
	canEditApp,
}: Readonly<{
	listing: ListingAutosave;
	canEditMeta: boolean;
	canEditApp: boolean;
}>) {
	const { t } = useTranslation("settings");
	const { draftApp, draftMetadata, edit, commit } = listing;
	if (!draftApp || !draftMetadata) return null;

	const links = [
		["website", t("website", "Website"), "https://"],
		["docs_url", t("documentation", "Documentation"), "https://"],
		["support_url", t("support", "Support"), "https:// or mailto:"],
	] as const;

	return (
		<ListingSection
			id="discovery"
			title={t("listingPage.discovery", "Discovery")}
			description={t(
				"listingPage.discoveryDescription",
				"Where the store files it, and where people go for help.",
			)}
		>
			{canEditMeta && !canEditApp && (
				<PermissionNotice
					tone="readOnly"
					title={t("categoriesAreReadonly", "Categories are read-only")}
					description={t(
						"categoriesLiveOnTheProjectRecordSoOnlyAnOwnerCanChangeThem",
						"Categories live on the project record, so only an owner can change them.",
					)}
					missing={[RolePermissions.Owner]}
				/>
			)}
			<div
				id="listing-category"
				className="grid grid-cols-1 gap-4 sm:grid-cols-2"
			>
				<Field
					id="listing-primary-category"
					label={t("primaryCategory", "Primary category")}
				>
					<AppCategorySelect
						id="listing-primary-category"
						label={t("primaryCategory", "Primary category")}
						value={draftApp.primary_category ?? IAppCategory.Other}
						disabled={!canEditApp}
						onValueChange={(value) =>
							edit({ app: { primary_category: value } }, true)
						}
					/>
				</Field>
				<Field
					id="listing-secondary-category"
					label={t("secondaryCategory", "Secondary category")}
				>
					<AppCategorySelect
						id="listing-secondary-category"
						label={t("secondaryCategory", "Secondary category")}
						value={draftApp.secondary_category}
						disabled={!canEditApp}
						allowNone
						onValueChange={(value) =>
							edit({ app: { secondary_category: value } }, true)
						}
					/>
				</Field>
			</div>

			<Field label={t("tags", "Tags")}>
				<TagsField
					tags={draftMetadata.tags ?? []}
					disabled={!canEditMeta}
					onChange={(tags) => edit({ meta: { tags } }, true)}
				/>
			</Field>

			<div id="listing-links" className="grid grid-cols-1 gap-4 md:grid-cols-3">
				{links.map(([field, label, placeholder]) => (
					<Field key={field} id={`listing-${field}`} label={label}>
						<Input
							id={`listing-${field}`}
							type="url"
							placeholder={placeholder}
							value={draftMetadata[field] ?? ""}
							disabled={!canEditMeta}
							onChange={(event) =>
								edit({
									meta: { [field]: event.target.value } as ListingPatch["meta"],
								})
							}
							onBlur={commit}
						/>
					</Field>
				))}
			</div>
		</ListingSection>
	);
}

function ReleaseNotesSection({
	listing,
	canEditApp,
}: Readonly<{ listing: ListingAutosave; canEditApp: boolean }>) {
	const { t } = useTranslation("settings");
	const { draftApp, edit, commit } = listing;
	if (!draftApp) return null;

	return (
		<ListingSection
			id="release-notes"
			title={t("listingPage.releaseNotes", "Release notes")}
			description={t(
				"listingPage.releaseNotesDescription",
				"Shown as the latest release on the store page and the dashboard.",
			)}
		>
			{!canEditApp && (
				<PermissionNotice
					tone="readOnly"
					title={t(
						"listingPage.releaseNotesReadonly",
						"Release notes are read-only",
					)}
					description={t(
						"listingPage.releaseNotesReadonlyDescription",
						"Version and release notes live on the project record, so only an owner can change them.",
					)}
					missing={[RolePermissions.Owner]}
				/>
			)}
			<div className="flex flex-col gap-4 sm:flex-row">
				<Field
					id="listing-version"
					label={t("version", "Version")}
					className="sm:w-40"
				>
					<Input
						id="listing-version"
						placeholder="1.0.0"
						value={draftApp.version ?? ""}
						disabled={!canEditApp}
						onChange={(event) => edit({ app: { version: event.target.value } })}
						onBlur={commit}
					/>
				</Field>
				<Field
					id="listing-changelog"
					label={t("listingPage.whatsNew", "What's new")}
					className="flex-1"
				>
					<Textarea
						id="listing-changelog"
						rows={3}
						placeholder={t(
							"listingPage.whatsNewPlaceholder",
							"What changed in this version…",
						)}
						value={draftApp.changelog ?? ""}
						disabled={!canEditApp}
						onChange={(event) =>
							edit({ app: { changelog: event.target.value } })
						}
						onBlur={commit}
					/>
				</Field>
			</div>
		</ListingSection>
	);
}

function ListingSkeleton() {
	return (
		<div className="mx-auto grid w-full max-w-6xl gap-6 lg:grid-cols-[minmax(0,1fr)_320px]">
			<div className="space-y-4">
				<Skeleton className="h-10 w-48" />
				<Skeleton className="h-96 w-full rounded-xl" />
				<Skeleton className="h-64 w-full rounded-xl" />
			</div>
			<Skeleton className="h-80 w-full rounded-xl" />
		</div>
	);
}

/**
 * Listing: everything about how the project presents itself — its name, icon
 * and description in the library, its discovery data in the store, its
 * release notes, and what the public store page shows. Saves as you go.
 */
export function ListingPage() {
	const { t } = useTranslation("settings");
	const searchParams = useSearchParams();
	const appId = searchParams.get("id") ?? "";
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	const permissions = useDashboardPermissions(appId);

	const app = useInvoke(
		backend.appState.getApp,
		backend.appState,
		[appId],
		appId.length > 0,
	);
	const metadata = useInvoke(
		backend.appState.getAppMeta,
		backend.appState,
		[appId],
		appId.length > 0,
	);

	const refresh = useCallback(async () => {
		await Promise.all([app.refetch(), metadata.refetch()]);
		await invalidate(backend.appState.getApps, []);
	}, [app, metadata, invalidate, backend.appState]);

	const listing = useListingAutosave(
		appId,
		app.data,
		metadata.data,
		permissions,
		refresh,
	);
	const checklist = useListingChecklist(
		listing.draftApp,
		listing.draftMetadata ?? metadata.data,
	);

	if (
		!appId ||
		!isRecord(app.data) ||
		!isRecord(metadata.data) ||
		permissions.isLoading ||
		!listing.draftApp ||
		!listing.draftMetadata
	) {
		return <ListingSkeleton />;
	}

	const offline = app.data.visibility === IAppVisibility.Offline;
	const previewMetadata: IMetadata = {
		...listing.draftMetadata,
		icon: metadata.data.icon,
		thumbnail: metadata.data.thumbnail,
	};

	return (
		<div className="mx-auto flex w-full max-w-6xl flex-col gap-6 px-1 pb-10">
			<div className="flex flex-wrap items-end justify-between gap-3">
				<div className="space-y-1">
					<h1 className="text-2xl font-bold tracking-tight">
						{t("listingPage.title", "Listing")}
					</h1>
					<p className="text-sm text-muted-foreground">
						{t(
							"listingPage.description",
							"How this app shows up in your library, in the store and on its store page.",
						)}
					</p>
				</div>
				<div className="flex items-center gap-3">
					<ShowcaseSaveIndicator state={listing.saveState} />
					{!offline && (
						<Button asChild size="sm">
							<Link href={`/store?id=${appId}`}>
								<ExternalLinkIcon className="size-4" />
								{t("listingPage.openStorePage", "Open store page")}
							</Link>
						</Button>
					)}
				</div>
			</div>

			<div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_320px]">
				<div className="flex min-w-0 flex-col gap-4">
					<BasicsSection
						appId={appId}
						metadata={metadata.data}
						listing={listing}
						canEditMeta={permissions.canWriteMeta}
						canEditApp={permissions.canWriteApp}
						onMediaChanged={refresh}
					/>
					<DiscoverySection
						listing={listing}
						canEditMeta={permissions.canWriteMeta}
						canEditApp={permissions.canWriteApp}
					/>
					<ReleaseNotesSection
						listing={listing}
						canEditApp={permissions.canWriteApp}
					/>
					<ShowcaseSettingsSection
						appId={appId}
						offline={offline}
						className="pt-2"
					/>
				</div>
				<ListingAside
					app={listing.draftApp}
					metadata={previewMetadata}
					items={checklist.items}
					done={checklist.done}
				/>
			</div>
		</div>
	);
}
