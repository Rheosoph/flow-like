"use client";

import { useTranslation } from "@flow-like/locales";
import { useQueryClient } from "@tanstack/react-query";
import {
	AlertTriangle,
	Check,
	ChevronDown,
	FileArchive,
	FileCode,
	FileText,
	LayoutTemplate,
	Loader2,
	Upload,
	X,
} from "lucide-react";
import {
	type ChangeEvent,
	type DragEvent,
	useCallback,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { apiErrorMessage } from "../../lib/api-error";
import { getErrorMessage } from "../../lib/error-message";
import {
	type InspectedWidgetBundle,
	MAX_MANIFEST_FILE_BYTES,
	MAX_PACKAGE_FILE_BYTES,
	type ParsedUploadManifest,
	type PublishUploadProgress,
	assertFileSize,
	buildPublishWireManifest,
	bumpPatchVersion,
	inspectPackageArchive,
	inspectWidgetBundle,
	isValidPackageId,
	isValidUploadVersion,
	isValidWasmBinary,
	manifestFromRegistryEntry,
	parsePackageManifestText,
	publishPackageFromBrowser,
} from "../../lib/package-transfer";
import { asArray } from "../../lib/response-shape";
import {
	MemoryTier,
	type OAuthScopeRequirement,
	type PackageAuthor,
	type PackageSkillEntry,
	type RegistryEntry,
	TimeoutTier,
	type WasmPackageCategory,
} from "../../lib/schema/wasm";
import { publicNameFromClaims } from "../../lib/user-display";
import { cn, humanFileSize } from "../../lib/utils";
import type { GenericFetcher } from "../pages/store/store-package-detail";
import {
	Alert,
	AlertDescription,
	AlertTitle,
	Badge,
	Button,
	Collapsible,
	CollapsibleContent,
	CollapsibleTrigger,
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
	Label,
	Progress,
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
	Separator,
	Textarea,
} from "../ui";
import {
	invalidatePackageLists,
	useHubProfile,
} from "./package-workspace/use-workspace-data";
import { liveVersion } from "./package-workspace/workspace-model";

export interface PackageUploadDialogProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	existingEntry?: RegistryEntry;
	fetcher: GenericFetcher;
	auth?: unknown;
	onPublished?: (result: {
		packageId: string;
		version: string;
		isNewPackage: boolean;
	}) => void;
}

interface UploadFormState {
	id: string;
	name: string;
	version: string;
	description: string;
	releaseNotes: string;
	license: string;
	repository: string;
	homepage: string;
	keywords: string;
	memoryTier: MemoryTier;
	timeoutTier: TimeoutTier;
	allowedHosts: string;
}

interface PreservedManifestExtras {
	authors?: PackageAuthor[];
	primaryCategory?: WasmPackageCategory;
	secondaryCategory?: WasmPackageCategory;
	minFlowLikeVersion?: string;
	oauthScopes?: OAuthScopeRequirement[];
	skills?: PackageSkillEntry[];
	metadata?: Record<string, unknown>;
	missingSkillInstructions?: string[];
}

type IdCheckState = "idle" | "checking" | "available" | "owned" | "taken";
type VersionCheckState = "idle" | "checking" | "available" | "taken" | "bumped";

const ACCEPTED_FILE_TYPES = ".zip,.flpkg,.wasm,.flwb,.toml,.json";

function initialFormState(existingEntry?: RegistryEntry): {
	form: UploadFormState;
	extras: PreservedManifestExtras;
} {
	if (!existingEntry) {
		return {
			form: {
				id: "",
				name: "",
				version: "0.1.0",
				description: "",
				releaseNotes: "",
				license: "MIT",
				repository: "",
				homepage: "",
				keywords: "",
				memoryTier: MemoryTier.Standard,
				timeoutTier: TimeoutTier.Standard,
				allowedHosts: "",
			},
			extras: {},
		};
	}

	const parsed = manifestFromRegistryEntry(existingEntry);
	const versions = asArray(existingEntry.versions);
	const latest =
		liveVersion(versions)?.version ?? versions[0]?.version ?? parsed.version;
	const nextVersion = latest ? bumpPatchVersion(latest) : "0.1.0";

	return {
		form: {
			id: existingEntry.id,
			name: parsed.name ?? "",
			version: nextVersion === latest ? "" : nextVersion,
			description: parsed.description ?? "",
			releaseNotes: "",
			license: parsed.license ?? "MIT",
			repository: parsed.repository ?? "",
			homepage: parsed.homepage ?? "",
			keywords: (parsed.keywords ?? []).join(", "),
			memoryTier: parsed.memoryTier ?? MemoryTier.Standard,
			timeoutTier: parsed.timeoutTier ?? TimeoutTier.Standard,
			allowedHosts: (parsed.allowedHosts ?? []).join(", "),
		},
		extras: {
			authors: parsed.authors,
			primaryCategory: parsed.primaryCategory,
			secondaryCategory: parsed.secondaryCategory,
			minFlowLikeVersion: parsed.minFlowLikeVersion,
			oauthScopes: parsed.oauthScopes,
			skills: parsed.skills,
			metadata: parsed.metadata,
			missingSkillInstructions: parsed.missingSkillInstructions,
		},
	};
}

function mergeParsedManifest(
	prevForm: UploadFormState,
	prevExtras: PreservedManifestExtras,
	parsed: ParsedUploadManifest,
	lockedId?: string,
): {
	form: UploadFormState;
	extras: PreservedManifestExtras;
	idMismatch?: string;
} {
	const incomingId = parsed.id?.trim();
	const idMismatch =
		lockedId && incomingId && incomingId !== lockedId ? incomingId : undefined;

	return {
		form: {
			...prevForm,
			id: lockedId ?? incomingId ?? prevForm.id,
			name: parsed.name ?? prevForm.name,
			version: parsed.version ?? prevForm.version,
			description:
				parsed.description !== undefined && parsed.description !== ""
					? parsed.description
					: prevForm.description,
			license: parsed.license ?? prevForm.license,
			repository: parsed.repository ?? prevForm.repository,
			homepage: parsed.homepage ?? prevForm.homepage,
			keywords: parsed.keywords
				? parsed.keywords.join(", ")
				: prevForm.keywords,
			memoryTier: parsed.memoryTier ?? prevForm.memoryTier,
			timeoutTier: parsed.timeoutTier ?? prevForm.timeoutTier,
			allowedHosts: parsed.allowedHosts
				? parsed.allowedHosts.join(", ")
				: prevForm.allowedHosts,
		},
		extras: {
			...prevExtras,
			authors: parsed.authors ?? prevExtras.authors,
			primaryCategory: parsed.primaryCategory ?? prevExtras.primaryCategory,
			secondaryCategory:
				parsed.secondaryCategory ?? prevExtras.secondaryCategory,
			minFlowLikeVersion:
				parsed.minFlowLikeVersion ?? prevExtras.minFlowLikeVersion,
			oauthScopes: parsed.oauthScopes ?? prevExtras.oauthScopes,
			skills: parsed.skills ?? prevExtras.skills,
			metadata: parsed.metadata ?? prevExtras.metadata,
			missingSkillInstructions: parsed.missingSkillInstructions,
		},
		idMismatch,
	};
}

function stageLabel(
	t: ReturnType<typeof useTranslation>["t"],
	stage: PublishUploadProgress["stage"],
): string {
	switch (stage) {
		case "requesting_urls":
			return t("uploadStagePreparing", "Preparing upload…");
		case "uploading_wasm":
			return t("uploadStageWasm", "Uploading WASM binary…");
		case "uploading_widgets":
			return t("uploadStageWidgets", "Uploading widget bundle…");
		case "publishing":
			return t("uploadStagePublishing", "Finalizing package version…");
	}
}

function ArtifactDropZone({
	busy,
	onFiles,
}: Readonly<{
	busy: boolean;
	onFiles: (files: FileList | File[]) => void;
}>) {
	const { t } = useTranslation("common");
	const inputId = useId();
	const inputRef = useRef<HTMLInputElement>(null);
	const [dragging, setDragging] = useState(false);

	const handleDrop = useCallback(
		(event: DragEvent<HTMLDivElement>) => {
			event.preventDefault();
			setDragging(false);
			if (busy || !event.dataTransfer.files.length) return;
			onFiles(event.dataTransfer.files);
		},
		[busy, onFiles],
	);

	const handleChange = useCallback(
		(event: ChangeEvent<HTMLInputElement>) => {
			if (event.target.files?.length) {
				onFiles(event.target.files);
			}
			event.target.value = "";
		},
		[onFiles],
	);

	return (
		<div
			onDragOver={(event) => {
				event.preventDefault();
				if (!busy) setDragging(true);
			}}
			onDragLeave={() => setDragging(false)}
			onDrop={handleDrop}
			className={cn(
				"rounded-xl border border-dashed px-4 py-5 text-center transition-colors",
				dragging
					? "border-primary bg-primary/5"
					: "border-border/70 bg-muted/20 hover:bg-muted/35",
				busy && "pointer-events-none opacity-60",
			)}
		>
			<input
				ref={inputRef}
				id={inputId}
				type="file"
				multiple
				accept={ACCEPTED_FILE_TYPES}
				className="hidden"
				disabled={busy}
				onChange={handleChange}
			/>
			<div className="mx-auto flex max-w-md flex-col items-center gap-2">
				<div className="flex size-10 items-center justify-center rounded-full bg-muted text-muted-foreground">
					<Upload className="size-4" />
				</div>
				<div className="space-y-1">
					<p className="text-sm font-medium">
						{t(
							"uploadDropArtifactsTitle",
							"Drop an exported package .zip or build artifacts",
						)}
					</p>
					<p className="text-xs text-muted-foreground">
						{t(
							"uploadDropArtifactsHint",
							"Supports .zip package bundles, compiled .wasm nodes, .flwb widget bundles, and flow-like.toml or manifest.json.",
						)}
					</p>
				</div>
				<Button
					type="button"
					variant="outline"
					size="sm"
					disabled={busy}
					onClick={() => inputRef.current?.click()}
				>
					{t("uploadChooseFiles", "Choose files")}
				</Button>
			</div>
		</div>
	);
}

function ArtifactRow({
	icon: Icon,
	title,
	detail,
	badge,
	onRemove,
	busy,
}: Readonly<{
	icon: typeof FileCode;
	title: string;
	detail: string;
	badge?: string;
	onRemove: () => void;
	busy: boolean;
}>) {
	const { t } = useTranslation("common");
	return (
		<div className="flex items-center gap-3 rounded-lg border border-border/60 bg-muted/25 px-3 py-2">
			<Icon className="size-4 shrink-0 text-muted-foreground" />
			<div className="min-w-0 flex-1">
				<div className="flex items-center gap-2">
					<span className="truncate font-mono text-xs font-medium">
						{title}
					</span>
					{badge && (
						<Badge variant="secondary" className="text-[10px]">
							{badge}
						</Badge>
					)}
				</div>
				<p className="truncate text-xs text-muted-foreground">{detail}</p>
			</div>
			<Button
				type="button"
				variant="ghost"
				size="icon"
				className="size-7 shrink-0"
				disabled={busy}
				aria-label={t("uploadRemoveArtifact", "Remove {{name}}", {
					name: title,
				})}
				onClick={onRemove}
			>
				<X className="size-3.5" />
			</Button>
		</div>
	);
}

export function PackageUploadDialog({
	open,
	onOpenChange,
	existingEntry,
	fetcher,
	auth,
	onPublished,
}: Readonly<PackageUploadDialogProps>) {
	const { t } = useTranslation("common");
	const profile = useHubProfile();
	const queryClient = useQueryClient();

	const [{ form, extras }, setDraft] = useState(() =>
		initialFormState(existingEntry),
	);
	const [wasmArtifact, setWasmArtifact] = useState<{
		fileName: string;
		bytes: Uint8Array;
	} | null>(null);
	const [widgetBundle, setWidgetBundle] =
		useState<InspectedWidgetBundle | null>(null);
	const [manifestSourceLabel, setManifestSourceLabel] = useState<string | null>(
		null,
	);
	const [detailsOpen, setDetailsOpen] = useState(!existingEntry);
	const [idCheckState, setIdCheckState] = useState<IdCheckState>("idle");
	const [versionCheckState, setVersionCheckState] =
		useState<VersionCheckState>("idle");
	const [notice, setNotice] = useState<string | null>(null);
	const [errorMessage, setErrorMessage] = useState<string | null>(null);
	const [progress, setProgress] = useState<PublishUploadProgress | null>(null);
	const abortRef = useRef<AbortController | null>(null);
	const fileGenerationRef = useRef(0);
	const appliedResetKeyRef = useRef<string | null>(null);

	const resetState = useCallback(() => {
		fileGenerationRef.current += 1;
		setDraft(initialFormState(existingEntry));
		setWasmArtifact(null);
		setWidgetBundle(null);
		setManifestSourceLabel(null);
		setDetailsOpen(!existingEntry);
		setIdCheckState(existingEntry ? "owned" : "idle");
		setVersionCheckState("idle");
		setNotice(null);
		setErrorMessage(null);
		setProgress(null);
	}, [existingEntry]);

	const resetKey = open ? (existingEntry?.id ?? "") : null;
	useEffect(() => {
		if (appliedResetKeyRef.current === resetKey) return;
		appliedResetKeyRef.current = resetKey;
		if (resetKey !== null) {
			resetState();
			return;
		}
		fileGenerationRef.current += 1;
		abortRef.current?.abort();
		abortRef.current = null;
	}, [resetKey, resetState]);

	const isUploading = progress !== null;

	const updateField = useCallback(
		<K extends keyof UploadFormState>(key: K, value: UploadFormState[K]) => {
			setDraft((prev) => ({
				...prev,
				form: { ...prev.form, [key]: value },
			}));
			if (key === "id") setIdCheckState("idle");
			if (key === "version") setVersionCheckState("idle");
		},
		[],
	);

	const applyManifest = useCallback(
		(parsed: ParsedUploadManifest, sourceLabel: string) => {
			let mismatchId: string | undefined;
			setDraft((prev) => {
				const merged = mergeParsedManifest(
					prev.form,
					prev.extras,
					parsed,
					existingEntry?.id,
				);
				mismatchId = merged.idMismatch;
				return { form: merged.form, extras: merged.extras };
			});
			setManifestSourceLabel(sourceLabel);
			if (!existingEntry && parsed.id) setIdCheckState("idle");
			if (parsed.version) setVersionCheckState("idle");
			if (mismatchId) {
				setNotice(
					t(
						"uploadManifestIdLockedNotice",
						"The dropped manifest names {{incoming}}, keeping package id {{locked}}.",
						{ incoming: mismatchId, locked: existingEntry?.id ?? "" },
					),
				);
			}
		},
		[existingEntry, t],
	);

	const handleFiles = useCallback(
		async (fileList: FileList | File[]) => {
			setErrorMessage(null);
			setNotice(null);
			const files = Array.from(fileList);
			const generation = fileGenerationRef.current;
			const stale = () => generation !== fileGenerationRef.current;
			const readBytes = async (file: File) => {
				assertFileSize(file, MAX_PACKAGE_FILE_BYTES);
				return new Uint8Array(await file.arrayBuffer());
			};
			const readText = async (file: File) => {
				assertFileSize(file, MAX_MANIFEST_FILE_BYTES);
				return file.text();
			};

			for (const file of files) {
				if (stale()) return;
				const lower = file.name.toLowerCase();
				try {
					if (lower.endsWith(".zip") || lower.endsWith(".flpkg")) {
						const archive = await inspectPackageArchive(
							await readBytes(file),
							file.name,
						);
						if (stale()) return;
						if (archive.wasm) {
							setWasmArtifact(archive.wasm);
						}
						if (archive.widgetBundle) {
							setWidgetBundle(archive.widgetBundle);
						}
						if (archive.manifest) {
							applyManifest(
								archive.manifest,
								`${file.name} (${archive.manifestSource ?? "manifest"})`,
							);
						} else if (archive.widgetBundle) {
							const bundle = archive.widgetBundle;
							setDraft((prev) => ({
								...prev,
								form: {
									...prev.form,
									id: existingEntry?.id ?? (prev.form.id || bundle.packageId),
									version: bundle.packageVersion || prev.form.version,
								},
							}));
						}
					} else if (lower.endsWith(".wasm")) {
						const bytes = await readBytes(file);
						if (stale()) return;
						if (!isValidWasmBinary(bytes)) {
							throw new Error(
								t(
									"uploadInvalidWasmFile",
									'"{{name}}" is not a valid compiled WASM module.',
									{ name: file.name },
								),
							);
						}
						setWasmArtifact({ fileName: file.name, bytes });
					} else if (lower.endsWith(".flwb")) {
						const inspected = await inspectWidgetBundle(
							await readBytes(file),
							file.name,
						);
						if (stale()) return;
						setWidgetBundle(inspected);
						setDraft((prev) => ({
							...prev,
							form: {
								...prev.form,
								id: existingEntry?.id ?? (prev.form.id || inspected.packageId),
								version: prev.form.version || inspected.packageVersion,
							},
						}));
					} else if (lower.endsWith(".toml") || lower.endsWith(".json")) {
						const text = await readText(file);
						if (stale()) return;
						applyManifest(
							parsePackageManifestText(
								text,
								lower.endsWith(".toml") ? "toml" : "json",
							),
							file.name,
						);
					} else {
						throw new Error(
							t(
								"uploadUnsupportedFileType",
								'Unsupported file "{{name}}". Choose a .zip, .wasm, .flwb, .toml, or .json file.',
								{ name: file.name },
							),
						);
					}
				} catch (error) {
					if (stale()) return;
					setErrorMessage(getErrorMessage(error));
				}
			}
		},
		[applyManifest, existingEntry, t],
	);

	const handleCheckId = useCallback(async () => {
		const hubProfile = profile.data?.hub_profile;
		if (!hubProfile || !form.id.trim()) return;
		setIdCheckState("checking");
		try {
			const result = await fetcher<{
				available: boolean;
				owned_by_caller: boolean;
			}>(
				hubProfile,
				"registry/check-id",
				{
					method: "POST",
					body: JSON.stringify({ id: form.id.trim() }),
				},
				auth,
			);
			if (result.available && result.owned_by_caller) {
				setIdCheckState("owned");
			} else if (result.available) {
				setIdCheckState("available");
			} else {
				setIdCheckState("taken");
			}
		} catch (error) {
			setIdCheckState("idle");
			toast.error(
				apiErrorMessage(
					error,
					t("uploadCheckIdFailed", "Failed to check ID availability"),
				),
			);
		}
	}, [auth, fetcher, form.id, profile.data, t]);

	const handleCheckVersion = useCallback(async () => {
		const hubProfile = profile.data?.hub_profile;
		if (!hubProfile || !form.id.trim() || !form.version.trim()) return;
		setVersionCheckState("checking");
		try {
			const result = await fetcher<{ available: boolean }>(
				hubProfile,
				"registry/check-version",
				{
					method: "POST",
					body: JSON.stringify({
						id: form.id.trim(),
						version: form.version.trim(),
					}),
				},
				auth,
			);
			if (result.available) {
				setVersionCheckState("available");
			} else {
				const bumped = bumpPatchVersion(form.version.trim());
				if (bumped !== form.version.trim()) {
					setDraft((prev) => ({
						...prev,
						form: { ...prev.form, version: bumped },
					}));
					setVersionCheckState("bumped");
					toast.info(
						t(
							"versionVersionAlreadyExistsBumpedToBumped",
							"Version {{version}} already exists, bumped to {{bumped}}",
							{ version: form.version.trim(), bumped },
						),
					);
				} else {
					setVersionCheckState("taken");
				}
			}
		} catch (error) {
			setVersionCheckState("idle");
			toast.error(
				apiErrorMessage(
					error,
					t("uploadCheckVersionFailed", "Failed to check version availability"),
				),
			);
		}
	}, [auth, fetcher, form.id, form.version, profile.data, t]);

	const trimmedId = form.id.trim();
	const trimmedVersion = form.version.trim();
	const trimmedName = form.name.trim();
	const trimmedDescription = form.description.trim();

	const idInvalid = trimmedId.length > 0 && !isValidPackageId(trimmedId);
	const versionInvalid =
		trimmedVersion.length > 0 && !isValidUploadVersion(trimmedVersion);

	const widgetBundleMismatch = useMemo(() => {
		if (!widgetBundle) return null;
		const idDiffers =
			trimmedId.length > 0 && widgetBundle.packageId !== trimmedId;
		const versionDiffers =
			trimmedVersion.length > 0 &&
			widgetBundle.packageVersion !== trimmedVersion;
		if (!idDiffers && !versionDiffers) return null;
		return t(
			"uploadWidgetBundleMismatch",
			"Widget bundle targets {{bundleId}} v{{bundleVersion}}, which must match package ID and version above.",
			{
				bundleId: widgetBundle.packageId,
				bundleVersion: widgetBundle.packageVersion,
			},
		);
	}, [t, trimmedId, trimmedVersion, widgetBundle]);

	const missingSkills = extras.missingSkillInstructions ?? [];
	const hasArtifacts = Boolean(wasmArtifact || widgetBundle);
	const canSubmit =
		!isUploading &&
		Boolean(profile.data?.hub_profile) &&
		hasArtifacts &&
		isValidPackageId(trimmedId) &&
		isValidUploadVersion(trimmedVersion) &&
		trimmedName.length > 0 &&
		trimmedDescription.length > 0 &&
		idCheckState !== "taken" &&
		versionCheckState !== "taken" &&
		!widgetBundleMismatch &&
		missingSkills.length === 0;

	const handleSubmit = useCallback(async () => {
		const hubProfile = profile.data?.hub_profile;
		if (!hubProfile || !canSubmit) return;

		setErrorMessage(null);
		const controller = new AbortController();
		abortRef.current = controller;

		try {
			const claims = (
				auth as {
					user?: {
						profile?: {
							name?: string;
							preferred_username?: string;
							email?: string;
						};
					};
				} | null
			)?.user?.profile;
			const claimAuthor = publicNameFromClaims(claims);
			const authors =
				extras.authors && extras.authors.length > 0
					? extras.authors
					: claimAuthor
						? [{ name: claimAuthor }]
						: [];

			const manifestWire = buildPublishWireManifest({
				id: trimmedId,
				name: trimmedName,
				version: trimmedVersion,
				description: trimmedDescription,
				license: form.license,
				repository: form.repository,
				homepage: form.homepage,
				keywords: form.keywords
					.split(",")
					.map((item) => item.trim())
					.filter(Boolean),
				primaryCategory: extras.primaryCategory,
				secondaryCategory: extras.secondaryCategory,
				minFlowLikeVersion: extras.minFlowLikeVersion,
				authors,
				memoryTier: form.memoryTier,
				timeoutTier: form.timeoutTier,
				allowedHosts: form.allowedHosts
					.split(",")
					.map((item) => item.trim())
					.filter(Boolean),
				oauthScopes: extras.oauthScopes,
				skills: extras.skills,
				metadata: extras.metadata,
				widgetBundle: widgetBundle ?? undefined,
			});

			const result = await publishPackageFromBrowser({
				fetcher,
				profile: hubProfile,
				auth,
				manifestWire,
				releaseNotes: form.releaseNotes,
				wasm: wasmArtifact ?? undefined,
				widgetBundle: widgetBundle ?? undefined,
				onProgress: setProgress,
				signal: controller.signal,
			});

			invalidatePackageLists(queryClient, result.packageId);
			toast.success(
				result.message ??
					t("uploadPublishedSuccess", "Published {{id}} v{{version}}", {
						id: result.packageId,
						version: result.version,
					}),
			);
			setProgress(null);
			onOpenChange(false);
			onPublished?.({
				packageId: result.packageId,
				version: result.version,
				isNewPackage: !existingEntry,
			});
		} catch (error) {
			setProgress(null);
			if (controller.signal.aborted) return;
			setErrorMessage(apiErrorMessage(error, getErrorMessage(error)));
		} finally {
			abortRef.current = null;
		}
	}, [
		auth,
		canSubmit,
		existingEntry,
		extras,
		fetcher,
		form.allowedHosts,
		form.homepage,
		form.keywords,
		form.license,
		form.memoryTier,
		form.releaseNotes,
		form.repository,
		form.timeoutTier,
		onOpenChange,
		onPublished,
		profile.data,
		queryClient,
		t,
		trimmedDescription,
		trimmedId,
		trimmedName,
		trimmedVersion,
		wasmArtifact,
		widgetBundle,
	]);

	const handleDialogOpenChange = useCallback(
		(nextOpen: boolean) => {
			if (!nextOpen && isUploading) {
				abortRef.current?.abort();
			}
			onOpenChange(nextOpen);
		},
		[isUploading, onOpenChange],
	);

	const showDetailsExpanded =
		detailsOpen || trimmedName.length === 0 || trimmedDescription.length === 0;

	return (
		<Dialog open={open} onOpenChange={handleDialogOpenChange}>
			<DialogContent className="flex max-h-[90vh] flex-col gap-0 p-0 sm:max-w-2xl">
				<DialogHeader className="border-b border-border/60 px-6 py-4">
					<DialogTitle className="flex items-center gap-2">
						<FileArchive className="size-5 text-primary" />
						{existingEntry
							? t("uploadPackageVersionTitle", "Upload new version")
							: t("uploadPackageTitle", "Upload package")}
					</DialogTitle>
					<DialogDescription>
						{existingEntry
							? t(
									"uploadPackageVersionDescription",
									"Upload a compiled .wasm binary, widget bundle (.flwb), or exported package .zip to publish a new version of {{id}}.",
									{ id: existingEntry.id },
								)
							: t(
									"uploadPackageDescription",
									"Import an exported package .zip or attach compiled .wasm and .flwb artifacts directly from your browser.",
								)}
					</DialogDescription>
				</DialogHeader>

				<div className="min-h-0 flex-1 space-y-5 overflow-y-auto px-6 py-5">
					<ArtifactDropZone busy={isUploading} onFiles={handleFiles} />

					{(wasmArtifact || widgetBundle || manifestSourceLabel) && (
						<div className="space-y-2">
							{wasmArtifact && (
								<ArtifactRow
									icon={FileCode}
									title={wasmArtifact.fileName}
									detail={t(
										"uploadWasmArtifactDetail",
										"Compiled WASM binary ({{size}})",
										{ size: humanFileSize(wasmArtifact.bytes.byteLength) },
									)}
									badge="WASM"
									busy={isUploading}
									onRemove={() => setWasmArtifact(null)}
								/>
							)}
							{widgetBundle && (
								<ArtifactRow
									icon={LayoutTemplate}
									title={widgetBundle.fileName}
									detail={t(
										"uploadWidgetArtifactDetail",
										"{{count}} widget(s) for {{id}} v{{version}} ({{size}})",
										{
											count: widgetBundle.widgets.length,
											id: widgetBundle.packageId,
											version: widgetBundle.packageVersion,
											size: humanFileSize(widgetBundle.size),
										},
									)}
									badge="FLWB"
									busy={isUploading}
									onRemove={() => setWidgetBundle(null)}
								/>
							)}
							{manifestSourceLabel && (
								<ArtifactRow
									icon={FileText}
									title={manifestSourceLabel}
									detail={t(
										"uploadManifestLoadedDetail",
										"Loaded manifest metadata and permissions",
									)}
									badge="Manifest"
									busy={isUploading}
									onRemove={() => setManifestSourceLabel(null)}
								/>
							)}
						</div>
					)}

					{notice && (
						<Alert>
							<AlertTriangle className="size-4" />
							<AlertDescription>{notice}</AlertDescription>
						</Alert>
					)}

					{widgetBundleMismatch && (
						<Alert variant="destructive">
							<AlertTriangle className="size-4" />
							<AlertDescription>{widgetBundleMismatch}</AlertDescription>
						</Alert>
					)}

					{missingSkills.length > 0 && (
						<Alert variant="destructive">
							<AlertTriangle className="size-4" />
							<AlertDescription>
								{t(
									"uploadMissingSkillInstructions",
									"Skills missing embedded instructions: {{skills}}. Export a full package .zip or include their SKILL.md files inside the archive.",
									{ skills: missingSkills.join(", ") },
								)}
							</AlertDescription>
						</Alert>
					)}

					<div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
						<div className="space-y-1.5">
							<Label htmlFor="upload-package-id">
								{t("packageId", "Package ID *")}
							</Label>
							<div className="flex gap-2">
								<Input
									id="upload-package-id"
									placeholder="com.example.my-package"
									value={form.id}
									disabled={Boolean(existingEntry) || isUploading}
									onChange={(event) => updateField("id", event.target.value)}
									className="flex-1 font-mono text-sm"
								/>
								{!existingEntry && (
									<Button
										type="button"
										variant="secondary"
										size="sm"
										disabled={
											!trimmedId ||
											idInvalid ||
											idCheckState === "checking" ||
											isUploading
										}
										onClick={handleCheckId}
									>
										{idCheckState === "checking" ? (
											<Loader2 className="size-4 animate-spin" />
										) : idCheckState === "available" ||
											idCheckState === "owned" ? (
											<Check className="size-4 text-good" />
										) : idCheckState === "taken" ? (
											<AlertTriangle className="size-4 text-destructive" />
										) : (
											t("publishCheck", "Check")
										)}
									</Button>
								)}
							</div>
							{idInvalid && (
								<p className="text-xs text-destructive">
									{t(
										"uploadInvalidPackageId",
										"Use only letters, digits, '.', '_' and '-'.",
									)}
								</p>
							)}
							{!existingEntry && idCheckState === "available" && (
								<p className="text-xs text-good">
									{t("idIsAvailable", "ID is available")}
								</p>
							)}
							{!existingEntry && idCheckState === "owned" && (
								<p className="text-xs text-good">
									{t("youOwnThisPackage", "You own this package")}
								</p>
							)}
							{!existingEntry && idCheckState === "taken" && (
								<p className="text-xs text-destructive">
									{t(
										"idIsAlreadyTakenByAnotherUser",
										"ID is already taken by another user",
									)}
								</p>
							)}
						</div>

						<div className="space-y-1.5">
							<Label htmlFor="upload-package-version">
								{t("version2", "Version *")}
							</Label>
							<div className="flex gap-2">
								<Input
									id="upload-package-version"
									placeholder="1.0.0"
									value={form.version}
									disabled={isUploading}
									onChange={(event) =>
										updateField("version", event.target.value)
									}
									className="flex-1 font-mono text-sm"
								/>
								<Button
									type="button"
									variant="secondary"
									size="sm"
									disabled={
										!trimmedId ||
										!trimmedVersion ||
										versionInvalid ||
										versionCheckState === "checking" ||
										isUploading
									}
									onClick={handleCheckVersion}
								>
									{versionCheckState === "checking" ? (
										<Loader2 className="size-4 animate-spin" />
									) : versionCheckState === "available" ||
										versionCheckState === "bumped" ? (
										<Check className="size-4 text-good" />
									) : versionCheckState === "taken" ? (
										<AlertTriangle className="size-4 text-destructive" />
									) : (
										t("publishCheck", "Check")
									)}
								</Button>
							</div>
							{versionInvalid && (
								<p className="text-xs text-destructive">
									{t(
										"uploadInvalidVersion",
										"Version cannot contain spaces, slashes, or '..'.",
									)}
								</p>
							)}
							{versionCheckState === "available" && (
								<p className="text-xs text-good">
									{t("versionIsAvailable", "Version is available")}
								</p>
							)}
							{versionCheckState === "bumped" && (
								<p className="text-xs text-tertiary">
									{t(
										"autobumpedToAvailableVersion",
										"Auto-bumped to available version",
									)}
								</p>
							)}
							{versionCheckState === "taken" && (
								<p className="text-xs text-destructive">
									{t(
										"uploadVersionTaken",
										"This version already exists. Pick a new version.",
									)}
								</p>
							)}
						</div>
					</div>

					<div className="space-y-1.5">
						<Label htmlFor="upload-release-notes">
							{t("uploadReleaseNotesLabel", "Release notes (optional)")}
						</Label>
						<Textarea
							id="upload-release-notes"
							rows={2}
							disabled={isUploading}
							value={form.releaseNotes}
							onChange={(event) =>
								updateField("releaseNotes", event.target.value)
							}
							placeholder={t(
								"uploadReleaseNotesPlaceholder",
								"Summarize what changed in this version…",
							)}
						/>
					</div>

					<Separator />

					<Collapsible
						open={showDetailsExpanded}
						onOpenChange={setDetailsOpen}
						className="space-y-4"
					>
						{existingEntry ? (
							<CollapsibleTrigger asChild>
								<button
									type="button"
									className="flex w-full items-center justify-between text-sm font-medium text-foreground hover:text-primary"
								>
									<span>
										{t(
											"uploadPackageDetailsAndPermissions",
											"Package details & permissions",
										)}
									</span>
									<ChevronDown
										className={cn(
											"size-4 transition-transform",
											showDetailsExpanded && "rotate-180",
										)}
									/>
								</button>
							</CollapsibleTrigger>
						) : (
							<h3 className="text-sm font-medium">
								{t(
									"uploadPackageDetailsAndPermissions",
									"Package details & permissions",
								)}
							</h3>
						)}

						<CollapsibleContent className="space-y-4">
							<div className="space-y-1.5">
								<Label htmlFor="upload-package-name">
									{t("displayName3", "Display Name *")}
								</Label>
								<Input
									id="upload-package-name"
									placeholder={t("myAwesomePackage", "My Awesome Package")}
									value={form.name}
									disabled={isUploading}
									onChange={(event) => updateField("name", event.target.value)}
								/>
							</div>

							<div className="space-y-1.5">
								<Label htmlFor="upload-package-description">
									{t("description2", "Description *")}
								</Label>
								<Textarea
									id="upload-package-description"
									rows={2}
									placeholder={t(
										"aBriefDescriptionOfWhatYourPackageDoes",
										"A brief description of what your package does...",
									)}
									value={form.description}
									disabled={isUploading}
									onChange={(event) =>
										updateField("description", event.target.value)
									}
								/>
							</div>

							<div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
								<div className="space-y-1.5">
									<Label htmlFor="upload-package-license">
										{t("license", "License")}
									</Label>
									<Input
										id="upload-package-license"
										placeholder="MIT"
										value={form.license}
										disabled={isUploading}
										onChange={(event) =>
											updateField("license", event.target.value)
										}
									/>
								</div>
								<div className="space-y-1.5">
									<Label htmlFor="upload-package-keywords">
										{t("keywords", "Keywords")}
									</Label>
									<Input
										id="upload-package-keywords"
										placeholder={t("aiDataTransform", "ai, data, transform")}
										value={form.keywords}
										disabled={isUploading}
										onChange={(event) =>
											updateField("keywords", event.target.value)
										}
									/>
								</div>
							</div>

							<div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
								<div className="space-y-1.5">
									<Label htmlFor="upload-package-repo">
										{t("repositoryUrl", "Repository URL")}
									</Label>
									<Input
										id="upload-package-repo"
										placeholder="https://github.com/..."
										value={form.repository}
										disabled={isUploading}
										onChange={(event) =>
											updateField("repository", event.target.value)
										}
									/>
								</div>
								<div className="space-y-1.5">
									<Label htmlFor="upload-package-homepage">
										{t("homepage", "Homepage")}
									</Label>
									<Input
										id="upload-package-homepage"
										placeholder="https://..."
										value={form.homepage}
										disabled={isUploading}
										onChange={(event) =>
											updateField("homepage", event.target.value)
										}
									/>
								</div>
							</div>

							<div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
								<div className="space-y-1.5">
									<Label>{t("memoryTier", "Memory Tier")}</Label>
									<Select
										value={form.memoryTier}
										disabled={isUploading}
										onValueChange={(value) =>
											updateField("memoryTier", value as MemoryTier)
										}
									>
										<SelectTrigger>
											<SelectValue />
										</SelectTrigger>
										<SelectContent>
											<SelectItem value={MemoryTier.Minimal}>
												{t("minimal16Mb", "Minimal (16 MB)")}
											</SelectItem>
											<SelectItem value={MemoryTier.Light}>
												{t("light32Mb", "Light (32 MB)")}
											</SelectItem>
											<SelectItem value={MemoryTier.Standard}>
												{t("standard64Mb", "Standard (64 MB)")}
											</SelectItem>
											<SelectItem value={MemoryTier.Heavy}>
												{t("heavy128Mb", "Heavy (128 MB)")}
											</SelectItem>
											<SelectItem value={MemoryTier.Intensive}>
												{t("intensive256Mb", "Intensive (256 MB)")}
											</SelectItem>
											<SelectItem value={MemoryTier.Large}>
												{t("large512Mb", "Large (512 MB)")}
											</SelectItem>
											<SelectItem value={MemoryTier.Huge}>
												{t("huge1Gb", "Huge (1 GB)")}
											</SelectItem>
											<SelectItem value={MemoryTier.Extreme}>
												{t("extreme2Gb", "Extreme (2 GB)")}
											</SelectItem>
											<SelectItem value={MemoryTier.Maximum}>
												{t("maximum4Gb", "Maximum (4 GB)")}
											</SelectItem>
										</SelectContent>
									</Select>
								</div>

								<div className="space-y-1.5">
									<Label>{t("timeoutTier", "Timeout Tier")}</Label>
									<Select
										value={form.timeoutTier}
										disabled={isUploading}
										onValueChange={(value) =>
											updateField("timeoutTier", value as TimeoutTier)
										}
									>
										<SelectTrigger>
											<SelectValue />
										</SelectTrigger>
										<SelectContent>
											<SelectItem value={TimeoutTier.Quick}>
												{t("quick5s", "Quick (5s)")}
											</SelectItem>
											<SelectItem value={TimeoutTier.Standard}>
												{t("standard30s", "Standard (30s)")}
											</SelectItem>
											<SelectItem value={TimeoutTier.Extended}>
												{t("extended60s", "Extended (60s)")}
											</SelectItem>
											<SelectItem value={TimeoutTier.LongRunning}>
												{t("longRunning5min", "Long Running (5min)")}
											</SelectItem>
											<SelectItem value={TimeoutTier.VeryLong}>
												{t("veryLong10min", "Very Long (10min)")}
											</SelectItem>
											<SelectItem value={TimeoutTier.Maximum}>
												{t("maximum30min", "Maximum (30min)")}
											</SelectItem>
										</SelectContent>
									</Select>
								</div>
							</div>

							<div className="space-y-1.5">
								<Label htmlFor="upload-allowed-hosts">
									{t(
										"allowedHostsCommaseparatedEmptyAll",
										"Allowed Hosts (comma-separated, empty = all)",
									)}
								</Label>
								<Input
									id="upload-allowed-hosts"
									placeholder={t(
										"apiexamplecomCdnexamplecom",
										"api.example.com, cdn.example.com",
									)}
									value={form.allowedHosts}
									disabled={isUploading}
									onChange={(event) =>
										updateField("allowedHosts", event.target.value)
									}
								/>
							</div>

							{((extras.oauthScopes?.length ?? 0) > 0 ||
								(extras.skills?.length ?? 0) > 0) && (
								<div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
									<span>
										{t(
											"uploadPreservedFromManifest",
											"Preserved from manifest:",
										)}
									</span>
									{(extras.oauthScopes ?? []).map((scope) => (
										<Badge key={scope.provider} variant="outline">
											{`OAuth: ${scope.provider}`}
										</Badge>
									))}
									{(extras.skills ?? []).map((skill) => (
										<Badge key={skill.name} variant="outline">
											{`Skill: ${skill.name}`}
										</Badge>
									))}
								</div>
							)}
						</CollapsibleContent>
					</Collapsible>

					{progress && (
						<div className="space-y-2 rounded-lg border border-border/60 bg-muted/25 p-3">
							<div className="flex items-center justify-between text-xs">
								<span className="font-medium">
									{stageLabel(t, progress.stage)}
								</span>
								<span className="tabular-nums text-muted-foreground">
									{`${progress.percent}%`}
								</span>
							</div>
							<Progress value={progress.percent} />
						</div>
					)}

					{errorMessage && (
						<Alert variant="destructive">
							<AlertTriangle className="size-4" />
							<AlertTitle>
								{t("uploadPublishFailedTitle", "Upload failed")}
							</AlertTitle>
							<AlertDescription>{errorMessage}</AlertDescription>
						</Alert>
					)}
				</div>

				<DialogFooter className="border-t border-border/60 px-6 py-4">
					<Button
						type="button"
						variant="outline"
						onClick={() => handleDialogOpenChange(false)}
					>
						{t("cancel", "Cancel")}
					</Button>
					<Button
						type="button"
						disabled={!canSubmit}
						onClick={() => void handleSubmit()}
					>
						{isUploading ? (
							<>
								<Loader2 className="size-4 animate-spin" />
								{t("publishing", "Publishing…")}
							</>
						) : (
							<>
								<Upload className="size-4" />
								{existingEntry
									? t("uploadVersionSubmit", "Upload version")
									: t("uploadPackageSubmit", "Upload & publish")}
							</>
						)}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
