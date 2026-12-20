"use client";

import { type FallbackTranslate, useTranslation } from "@flow-like/locales";
import { Download, Loader2, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { describeProfileTheme } from "../../lib/profile-themes";
import type { IProfile } from "../../lib/schema/profile/profile";
import { useBackend } from "../../state/backend-state";
import type { IInstantiateProfileTemplateResponse } from "../../state/backend-state/user-state";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import {
	Dialog,
	DialogClose,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../ui/dialog";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import { Textarea } from "../ui/textarea";
import { visibleProfileTags } from "./profile-template-model";
import { ProfileTemplatePicker } from "./profile-template-picker";

export function formatImportSummaryMessage(
	result: IInstantiateProfileTemplateResponse,
	t: FallbackTranslate,
): string {
	const parts: string[] = [];
	if (result.joined_app_ids.length > 0) {
		parts.push(
			t("profileTemplates.import.joinedApps", "joined {{count}} apps", {
				count: result.joined_app_ids.length,
				defaultValue_one: "joined {{count}} app",
			}),
		);
	}
	if (result.created_bots.length > 0) {
		parts.push(
			t(
				"profileTemplates.import.createdBots",
				"created {{count}} starter bots",
				{
					count: result.created_bots.length,
					defaultValue_one: "created {{count}} starter bot",
				},
			),
		);
	}
	if (result.mode === "local_only") {
		parts.push(
			t(
				"profileTemplates.import.createdLocally",
				"created locally without hub sync",
			),
		);
	}
	if (parts.length === 0) {
		return t("profileTemplates.import.imported", 'Imported "{{name}}".', {
			name: result.profile.name,
		});
	}
	return t(
		"profileTemplates.import.importedWithDetails",
		'Imported "{{name}}" ({{details}}).',
		{ name: result.profile.name, details: parts.join(", ") },
	);
}

export function formatImportSkippedMessage(
	result: IInstantiateProfileTemplateResponse,
	t: FallbackTranslate,
): string | null {
	const details: string[] = [];
	if (result.skipped_app_ids.length > 0) {
		details.push(
			t(
				"profileTemplates.import.skippedApps",
				"{{count}} apps unavailable for automatic join",
				{
					count: result.skipped_app_ids.length,
					defaultValue_one: "{{count}} app unavailable for automatic join",
				},
			),
		);
	}
	if (result.skipped_bots.length > 0) {
		details.push(
			t(
				"profileTemplates.import.skippedBots",
				"{{count}} starter bots skipped due to plan or capability limits",
				{
					count: result.skipped_bots.length,
					defaultValue_one:
						"{{count}} starter bot skipped due to plan or capability limits",
				},
			),
		);
	}
	return details.length > 0 ? details.join("; ") : null;
}

function templateKey(template: IProfile): string | null {
	return template.id ?? null;
}

export interface ImportHubProfileDialogProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	allowCustomHub?: boolean;
	defaultHub?: string;
	onImported?: (
		result: IInstantiateProfileTemplateResponse,
	) => void | Promise<void>;
}

/**
 * Dialog for browsing hub starter profile templates and instantiating one as a workspace profile.
 */
export function ImportHubProfileDialog({
	open,
	onOpenChange,
	allowCustomHub = false,
	defaultHub = "",
	onImported,
}: Readonly<ImportHubProfileDialogProps>) {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const [hubInput, setHubInput] = useState(defaultHub);
	const [activeHub, setActiveHub] = useState(defaultHub);
	const [templates, setTemplates] = useState<IProfile[]>([]);
	const [loading, setLoading] = useState(false);
	const [loadError, setLoadError] = useState<string | null>(null);
	const [selectedId, setSelectedId] = useState<string | null>(null);
	const [nameOverride, setNameOverride] = useState<string>();
	const [descriptionOverride, setDescriptionOverride] = useState<string>();
	const [importing, setImporting] = useState(false);
	const [importError, setImportError] = useState<string | null>(null);
	const busyRef = useRef(false);
	const loadSequenceRef = useRef(0);
	const titleRef = useRef<HTMLHeadingElement>(null);

	const selectedTemplate = useMemo(
		() => templates.find((item) => templateKey(item) === selectedId) ?? null,
		[templates, selectedId],
	);

	const name = nameOverride ?? selectedTemplate?.name ?? "";
	const description =
		descriptionOverride ?? selectedTemplate?.description ?? "";
	const theme = describeProfileTheme(selectedTemplate?.theme);

	const resetOverrides = useCallback(() => {
		setNameOverride(undefined);
		setDescriptionOverride(undefined);
		setImportError(null);
	}, []);

	const loadTemplates = useCallback(
		async (hubToFetch?: string) => {
			const sequence = ++loadSequenceRef.current;
			if (!backend.userState.getProfileTemplates) {
				setLoadError(
					t(
						"profileTemplates.import.unavailable",
						"Profile template import is not available on this host.",
					),
				);
				return;
			}
			setLoading(true);
			setLoadError(null);
			resetOverrides();
			try {
				const fetched = await backend.userState.getProfileTemplates(
					allowCustomHub ? hubToFetch?.trim() || undefined : undefined,
				);
				if (sequence !== loadSequenceRef.current) return;
				const list = fetched.filter((item) => templateKey(item) !== null);
				setTemplates(list);
				setSelectedId((prev) => {
					if (prev && list.some((item) => templateKey(item) === prev)) {
						return prev;
					}
					return list[0] ? templateKey(list[0]) : null;
				});
			} catch (error) {
				if (sequence !== loadSequenceRef.current) return;
				setTemplates([]);
				setSelectedId(null);
				setLoadError(
					error instanceof Error
						? error.message
						: t(
								"profileTemplates.import.loadFailed",
								"Failed to load profile templates from the hub.",
							),
				);
			} finally {
				if (sequence === loadSequenceRef.current) setLoading(false);
			}
		},
		[allowCustomHub, backend.userState, resetOverrides, t],
	);

	const loadTemplatesRef = useRef(loadTemplates);
	loadTemplatesRef.current = loadTemplates;

	useEffect(() => {
		if (!open) {
			loadSequenceRef.current++;
			return;
		}
		setHubInput(defaultHub);
		setActiveHub(defaultHub);
		void loadTemplatesRef.current(defaultHub);
	}, [open, defaultHub]);

	const handleImport = async () => {
		if (!selectedId || busyRef.current) return;
		if (!backend.userState.instantiateProfileTemplate) {
			setImportError(
				t(
					"profileTemplates.import.instantiateUnsupported",
					"Profile template instantiation is not supported here.",
				),
			);
			return;
		}
		const trimmedName = name.trim();
		if (!trimmedName) {
			setImportError(
				t(
					"profileTemplates.import.nameRequired",
					"Enter a profile name before importing.",
				),
			);
			return;
		}
		busyRef.current = true;
		setImporting(true);
		setImportError(null);
		try {
			const hubArg = allowCustomHub ? activeHub.trim() || undefined : undefined;
			const result = await backend.userState.instantiateProfileTemplate(
				{
					template_id: selectedId,
					name: trimmedName,
					description: description.trim() || null,
				},
				hubArg,
			);
			toast.success(formatImportSummaryMessage(result, t));
			const skipped = formatImportSkippedMessage(result, t);
			if (skipped) toast.info(skipped);
			await onImported?.(result);
			onOpenChange(false);
		} catch (error) {
			setImportError(
				error instanceof Error
					? error.message
					: t(
							"profileTemplates.import.importFailed",
							"Could not import this profile template.",
						),
			);
		} finally {
			busyRef.current = false;
			setImporting(false);
		}
	};

	const loadHub = () => {
		setActiveHub(hubInput);
		void loadTemplates(hubInput);
	};

	return (
		<Dialog
			open={open}
			onOpenChange={(nextOpen) => {
				if (!busyRef.current) onOpenChange(nextOpen);
			}}
		>
			<DialogContent
				className="gap-0 overflow-hidden rounded-2xl bg-card p-0 sm:max-w-[min(54rem,calc(100%-2rem))]"
				onOpenAutoFocus={(event) => {
					event.preventDefault();
					titleRef.current?.focus();
				}}
			>
				<DialogHeader className="gap-1.5 border-b px-5 py-4 pr-12 text-left sm:px-6 sm:py-5 sm:pr-12">
					<DialogTitle
						ref={titleRef}
						tabIndex={-1}
						className="text-xl leading-tight outline-none"
					>
						{t("profileTemplates.import.title", "Import hub profile")}
					</DialogTitle>
					<DialogDescription>
						{t(
							"profileTemplates.import.description",
							"Choose a starter profile and adjust its name and description before importing.",
						)}
					</DialogDescription>
				</DialogHeader>

				{allowCustomHub && (
					<div className="flex shrink-0 items-end gap-2 border-b px-5 py-3 sm:px-6">
						<div className="min-w-0 flex-1 space-y-1.5">
							<Label htmlFor="import-profile-hub-url">
								{t("profileTemplates.import.hubUrl", "Hub API URL")}
							</Label>
							<Input
								id="import-profile-hub-url"
								value={hubInput}
								disabled={loading || importing}
								placeholder="https://api.example.com"
								autoCapitalize="none"
								spellCheck={false}
								onChange={(event) => setHubInput(event.target.value)}
							/>
						</div>
						<Button
							type="button"
							variant="outline"
							title={t(
								"profileTemplates.import.loadTemplates",
								"Load templates",
							)}
							disabled={loading || importing}
							onClick={loadHub}
						>
							<RefreshCw
								className={loading ? "h-4 w-4 animate-spin" : "h-4 w-4"}
							/>
							<span className="sr-only sm:not-sr-only">
								{t("profileTemplates.import.loadTemplates", "Load templates")}
							</span>
						</Button>
					</div>
				)}

				<div className="min-h-0 overflow-y-auto overscroll-contain md:flex md:max-h-[32rem] md:overflow-hidden">
					{loadError ? (
						<div className="m-5 flex-1 space-y-3 overflow-y-auto rounded-xl border border-destructive/40 bg-destructive/5 p-4 text-sm [overflow-wrap:anywhere]">
							<p className="text-destructive">{loadError}</p>
							<Button
								type="button"
								variant="outline"
								size="sm"
								onClick={() => void loadTemplates(activeHub)}
							>
								{t("profileTemplates.import.retry", "Try again")}
							</Button>
						</div>
					) : (
						<ProfileTemplatePicker
							mode="single"
							templates={templates}
							selectedId={selectedId}
							onSelect={(id) => {
								if (id === selectedId) return;
								setSelectedId(id);
								resetOverrides();
							}}
							disabled={importing}
							loading={loading}
							className={
								templates.length || loading
									? "p-3 md:w-[42%] md:shrink-0 md:overflow-y-auto md:p-4"
									: "m-5 flex-1"
							}
						/>
					)}

					{loading ? (
						<div className="hidden h-[26rem] flex-1 border-l bg-muted/20 md:block" />
					) : (
						selectedTemplate && (
							<div className="min-w-0 flex-1 space-y-4 border-t bg-muted/20 p-5 md:overflow-y-auto md:border-t-0 md:border-l md:p-6">
								{selectedTemplate.thumbnail && (
									<img
										className="hidden aspect-[2.8] w-full rounded-xl object-cover md:[@media(min-height:40rem)]:block"
										src={selectedTemplate.thumbnail}
										alt=""
									/>
								)}
								<div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
									<span className="mr-auto flex min-w-0 items-center gap-1.5 [overflow-wrap:anywhere]">
										<span
											aria-hidden
											className="size-2.5 shrink-0 rounded-full bg-primary"
											style={{ backgroundColor: theme.primary }}
										/>
										{theme.label}
									</span>
									{visibleProfileTags(selectedTemplate.tags)
										.slice(0, 3)
										.map((tag) => (
											<Badge
												key={tag}
												variant="secondary"
												className="max-w-full whitespace-normal break-all text-[11px] font-medium"
											>
												{tag}
											</Badge>
										))}
								</div>
								<div className="space-y-1.5">
									<Label htmlFor="import-profile-name">
										{t("profileTemplates.import.nameLabel", "Profile name")}
									</Label>
									<Input
										id="import-profile-name"
										className="bg-card"
										maxLength={100}
										disabled={importing}
										value={name}
										onChange={(event) => setNameOverride(event.target.value)}
									/>
								</div>
								<div className="space-y-1.5">
									<Label htmlFor="import-profile-description">
										{t(
											"profileTemplates.import.descriptionLabel",
											"Description (optional)",
										)}
									</Label>
									<Textarea
										id="import-profile-description"
										rows={3}
										className="field-sizing-fixed resize-none bg-card leading-5"
										disabled={importing}
										value={description}
										onChange={(event) =>
											setDescriptionOverride(event.target.value)
										}
									/>
								</div>
							</div>
						)
					)}
				</div>

				{importError && (
					<p
						role="alert"
						className="max-h-24 overflow-y-auto px-5 py-2 text-sm text-destructive [overflow-wrap:anywhere]"
					>
						{importError}
					</p>
				)}

				<DialogFooter className="flex-row justify-end border-t px-5 py-3 sm:px-6 sm:py-4">
					<DialogClose asChild>
						<Button type="button" variant="ghost" disabled={importing}>
							{t("profileTemplates.import.cancel", "Cancel")}
						</Button>
					</DialogClose>
					<Button
						type="button"
						disabled={loading || importing || !selectedId || !name.trim()}
						onClick={handleImport}
					>
						{importing ? (
							<Loader2 className="h-4 w-4 animate-spin" />
						) : (
							<Download className="h-4 w-4" />
						)}
						{importing
							? t("profileTemplates.import.importing", "Importing…")
							: t("profileTemplates.import.submit", "Import profile")}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
