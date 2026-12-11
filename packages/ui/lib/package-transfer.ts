import type { WidgetContract } from "@flow-like/widget-sdk";
import { strFromU8, strToU8, unzipSync, zipSync } from "fflate";
import { parse as parseToml } from "smol-toml";
import type { GenericFetcher } from "../components/pages/store/store-package-detail";
import { readManifestOAuthScopes } from "./app-package-overview";
import { isRecord } from "./response-shape";
import type { IProfile } from "./schema/profile/profile";
import {
	MemoryTier,
	type OAuthScopeRequirement,
	type PackageAuthor,
	type PackageManifest,
	type PackageSkillEntry,
	type PackageWidgetEntry,
	type RegistryEntry,
	TimeoutTier,
	type WasmPackageCategory,
} from "./schema/wasm";
import { type ISignedUploadOptions, uploadToSignedUrl } from "./signed-upload";

const MEMORY_TIER_VALUES = new Set<string>(Object.values(MemoryTier));
const TIMEOUT_TIER_VALUES = new Set<string>(Object.values(TimeoutTier));
const VALID_PACKAGE_ID_RE = /^[A-Za-z0-9._-]+$/;
const WASM_MAGIC = [0x00, 0x61, 0x73, 0x6d] as const;
const MIB = 1024 * 1024;

export const MAX_PACKAGE_FILE_BYTES = 512 * MIB;
export const MAX_MANIFEST_FILE_BYTES = MIB;
/** Mirrors `flow_like_wasm_schema::widget_bundle::MAX_WIDGET_BUNDLE_ENTRY_BYTES`. */
export const MAX_ARCHIVE_ENTRY_BYTES = 500 * MIB;
export const MAX_ARCHIVE_TOTAL_BYTES = 1024 * MIB;

export function assertFileSize(
	file: { name: string; size: number },
	limit: number,
): void {
	if (file.size > limit) {
		throw new Error(
			`"${file.name}" is ${Math.ceil(file.size / MIB)} MiB, above the ${limit / MIB} MiB limit`,
		);
	}
}

function unzipBounded(bytes: Uint8Array, label: string) {
	assertFileSize(
		{ name: label, size: bytes.byteLength },
		MAX_PACKAGE_FILE_BYTES,
	);
	let total = 0;
	return unzipSync(bytes, {
		filter: (entry) => {
			if (entry.originalSize > MAX_ARCHIVE_ENTRY_BYTES) {
				throw new Error(
					`entry "${entry.name}" unpacks to more than ${MAX_ARCHIVE_ENTRY_BYTES / MIB} MiB`,
				);
			}
			total += entry.originalSize;
			if (total > MAX_ARCHIVE_TOTAL_BYTES) {
				throw new Error(
					`contents unpack to more than ${MAX_ARCHIVE_TOTAL_BYTES / MIB} MiB`,
				);
			}
			return true;
		},
	});
}

export interface InspectedWidgetBundle {
	fileName: string;
	bytes: Uint8Array;
	size: number;
	sha256: string;
	packageId: string;
	packageVersion: string;
	widgets: PackageWidgetEntry[];
}

export interface ParsedUploadManifest {
	id?: string;
	name?: string;
	version?: string;
	description?: string;
	license?: string;
	repository?: string;
	homepage?: string;
	keywords?: string[];
	primaryCategory?: WasmPackageCategory;
	secondaryCategory?: WasmPackageCategory;
	minFlowLikeVersion?: string;
	authors?: PackageAuthor[];
	memoryTier?: MemoryTier;
	timeoutTier?: TimeoutTier;
	allowedHosts?: string[];
	oauthScopes?: OAuthScopeRequirement[];
	skills?: PackageSkillEntry[];
	metadata?: Record<string, unknown>;
	missingSkillInstructions?: string[];
}

export interface ExtractedPackageArchive {
	fileName: string;
	manifest?: ParsedUploadManifest;
	manifestSource?: "manifest.json" | "flow-like.toml";
	wasm?: { fileName: string; bytes: Uint8Array };
	widgetBundle?: InspectedWidgetBundle;
}

export interface BuildPublishWireManifestInput {
	id: string;
	name: string;
	version: string;
	description: string;
	license?: string;
	repository?: string;
	homepage?: string;
	keywords?: string[];
	primaryCategory?: WasmPackageCategory;
	secondaryCategory?: WasmPackageCategory;
	minFlowLikeVersion?: string;
	authors?: PackageAuthor[];
	memoryTier: MemoryTier;
	timeoutTier: TimeoutTier;
	allowedHosts?: string[];
	oauthScopes?: OAuthScopeRequirement[];
	skills?: PackageSkillEntry[];
	metadata?: Record<string, unknown>;
	widgetBundle?: InspectedWidgetBundle;
}

export type PublishUploadStage =
	| "requesting_urls"
	| "uploading_wasm"
	| "uploading_widgets"
	| "publishing";

export interface PublishUploadProgress {
	stage: PublishUploadStage;
	percent: number;
}

export interface PublishPackageFromBrowserOptions {
	fetcher: GenericFetcher;
	profile: IProfile;
	auth?: unknown;
	manifestWire: Record<string, unknown>;
	releaseNotes?: string;
	wasm?: { bytes: Uint8Array; fileName?: string };
	widgetBundle?: InspectedWidgetBundle;
	onProgress?: (progress: PublishUploadProgress) => void;
	signal?: AbortSignal;
	uploadFile?: (
		url: string,
		file: Blob,
		options?: ISignedUploadOptions,
	) => Promise<void>;
}

export interface PublishPackageResult {
	packageId: string;
	version: string;
	message?: string;
}

export interface ExportPackageVersionBundleOptions {
	fetcher: GenericFetcher;
	profile: IProfile;
	auth?: unknown;
	packageId: string;
	version: string;
	signal?: AbortSignal;
	downloadBinary?: (url: string, signal?: AbortSignal) => Promise<Uint8Array>;
}

/** Exact mirror of `flow_like_wasm_schema::widget_frame::is_valid_package_id`. */
export function isValidPackageId(id: string): boolean {
	return (
		id.length > 0 && id !== "." && id !== ".." && VALID_PACKAGE_ID_RE.test(id)
	);
}

/** Exact mirror of `routes::registry::upload::is_valid_upload_version`. */
export function isValidUploadVersion(version: string): boolean {
	if (version.length === 0 || version.length > 128) return false;
	if (
		version.includes("..") ||
		version.includes("/") ||
		version.includes("\\")
	) {
		return false;
	}
	for (let index = 0; index < version.length; index += 1) {
		const code = version.charCodeAt(index);
		if (code < 0x20 || code === 0x7f || /\s/.test(version[index] ?? "")) {
			return false;
		}
	}
	return true;
}

export function isValidWasmBinary(bytes: Uint8Array): boolean {
	return (
		bytes.byteLength >= 8 &&
		bytes[0] === WASM_MAGIC[0] &&
		bytes[1] === WASM_MAGIC[1] &&
		bytes[2] === WASM_MAGIC[2] &&
		bytes[3] === WASM_MAGIC[3]
	);
}

export function bumpPatchVersion(version: string): string {
	const parts = version.split(".");
	if (parts.length !== 3) return version;
	const patch = Number.parseInt(parts[2] ?? "", 10);
	if (!/^\d+$/.test(parts[2] ?? "") || Number.isNaN(patch)) return version;
	return `${parts[0]}.${parts[1]}.${patch + 1}`;
}

export async function sha256Hex(bytes: Uint8Array): Promise<string> {
	const copy = new Uint8Array(bytes);
	const digest = await crypto.subtle.digest("SHA-256", copy.buffer);
	return Array.from(new Uint8Array(digest))
		.map((byte) => byte.toString(16).padStart(2, "0"))
		.join("");
}

function readOptionalText(value: unknown): string | undefined {
	return typeof value === "string" && value.trim().length > 0
		? value.trim()
		: undefined;
}

function readStringList(value: unknown): string[] | undefined {
	if (!Array.isArray(value)) return undefined;
	return value
		.filter((item): item is string => typeof item === "string")
		.map((item) => item.trim())
		.filter(Boolean);
}

function field(
	record: Record<string, unknown> | undefined,
	snake: string,
	camel: string,
): unknown {
	if (!record) return undefined;
	return record[snake] ?? record[camel];
}

function stripWithheldFlag(
	metadata: unknown,
): Record<string, unknown> | undefined {
	if (!isRecord(metadata)) return undefined;
	const cleaned: Record<string, unknown> = {};
	for (const [key, value] of Object.entries(metadata)) {
		if (key !== "nodes_withheld") {
			cleaned[key] = value;
		}
	}
	return cleaned;
}

function parseAuthors(value: unknown): PackageAuthor[] | undefined {
	if (!Array.isArray(value)) return undefined;
	const authors: PackageAuthor[] = [];
	for (const item of value) {
		if (typeof item === "string") {
			const name = item.trim();
			if (name) authors.push({ name });
			continue;
		}
		if (!isRecord(item)) continue;
		const name = readOptionalText(item.name);
		if (!name) continue;
		const email = readOptionalText(item.email);
		const url = readOptionalText(item.url);
		authors.push({
			name,
			...(email ? { email } : {}),
			...(url ? { url } : {}),
		});
	}
	return authors;
}

function parseSkills(value: unknown): {
	skills?: PackageSkillEntry[];
	missingSkillInstructions: string[];
} {
	if (!Array.isArray(value)) {
		return { skills: undefined, missingSkillInstructions: [] };
	}
	const skills: PackageSkillEntry[] = [];
	const missingSkillInstructions: string[] = [];
	for (const item of value) {
		if (!isRecord(item)) continue;
		const name = readOptionalText(item.name);
		const description =
			typeof item.description === "string" ? item.description : "";
		if (!name) continue;
		const instructionsFile = readOptionalText(
			field(item, "instructions_file", "instructionsFile"),
		);
		const instructions =
			typeof item.instructions === "string" &&
			item.instructions.trim().length > 0
				? item.instructions
				: undefined;
		if (!instructions) {
			missingSkillInstructions.push(name);
		}
		skills.push({
			name,
			description,
			...(instructionsFile ? { instructionsFile } : {}),
			...(instructions ? { instructions } : {}),
			tools: readStringList(item.tools) ?? [],
		});
	}
	return { skills, missingSkillInstructions };
}

function normalizeManifestRecord(
	raw: Record<string, unknown>,
): ParsedUploadManifest {
	const permissions = isRecord(raw.permissions) ? raw.permissions : undefined;
	const network =
		permissions && isRecord(permissions.network)
			? permissions.network
			: undefined;
	const memoryRaw = readOptionalText(permissions?.memory);
	const timeoutRaw = readOptionalText(permissions?.timeout);
	const memoryTier =
		memoryRaw && MEMORY_TIER_VALUES.has(memoryRaw)
			? (memoryRaw as MemoryTier)
			: undefined;
	const timeoutTier =
		timeoutRaw && TIMEOUT_TIER_VALUES.has(timeoutRaw)
			? (timeoutRaw as TimeoutTier)
			: undefined;
	const oauthScopes = readManifestOAuthScopes(raw).map((scope) => ({
		provider: scope.provider,
		scopes: scope.scopes,
		reason: scope.reason ?? "",
		required: scope.required,
	}));
	const { skills, missingSkillInstructions } = parseSkills(raw.skills);

	return {
		id: readOptionalText(raw.id),
		name: readOptionalText(raw.name),
		version: readOptionalText(raw.version),
		description:
			typeof raw.description === "string" ? raw.description : undefined,
		license: readOptionalText(raw.license),
		repository: readOptionalText(raw.repository),
		homepage: readOptionalText(raw.homepage),
		keywords: readStringList(raw.keywords),
		primaryCategory: readOptionalText(
			field(raw, "primary_category", "primaryCategory"),
		) as WasmPackageCategory | undefined,
		secondaryCategory: readOptionalText(
			field(raw, "secondary_category", "secondaryCategory"),
		) as WasmPackageCategory | undefined,
		minFlowLikeVersion: readOptionalText(
			field(raw, "min_flow_like_version", "minFlowLikeVersion"),
		),
		authors: parseAuthors(raw.authors),
		memoryTier,
		timeoutTier,
		allowedHosts: readStringList(
			field(network, "allowed_hosts", "allowedHosts"),
		),
		oauthScopes: oauthScopes.length > 0 ? oauthScopes : undefined,
		skills,
		metadata: stripWithheldFlag(raw.metadata),
		...(missingSkillInstructions.length > 0
			? { missingSkillInstructions }
			: {}),
	};
}

export function parsePackageManifestText(
	text: string,
	format: "json" | "toml",
): ParsedUploadManifest {
	const parsed: unknown =
		format === "toml" ? parseToml(text) : JSON.parse(text);
	if (!isRecord(parsed)) {
		throw new Error("Manifest must be a key-value object");
	}
	return normalizeManifestRecord(parsed);
}

export function manifestFromRegistryEntry(
	entry: RegistryEntry,
): ParsedUploadManifest {
	const raw = entry.manifest as unknown as Record<string, unknown>;
	const parsed = isRecord(raw) ? normalizeManifestRecord(raw) : {};
	const latest =
		entry.versions.find((version) => !version.yanked) ?? entry.versions[0];
	return {
		...parsed,
		id: entry.id || parsed.id,
		version: parsed.version ?? latest?.version,
	};
}

export async function inspectWidgetBundle(
	bytes: Uint8Array,
	fileName: string,
): Promise<InspectedWidgetBundle> {
	let files: Record<string, Uint8Array>;
	try {
		files = unzipBounded(bytes, fileName);
	} catch (error) {
		throw new Error(
			`Failed to read widget bundle "${fileName}": ${
				error instanceof Error ? error.message : String(error)
			}`,
		);
	}

	const bundleJsonBytes = files["bundle.json"];
	if (!bundleJsonBytes) {
		throw new Error(`Widget bundle "${fileName}" is missing bundle.json`);
	}

	let bundleManifest: unknown;
	try {
		bundleManifest = JSON.parse(strFromU8(bundleJsonBytes));
	} catch {
		throw new Error(`Widget bundle "${fileName}" has invalid bundle.json`);
	}

	if (!isRecord(bundleManifest)) {
		throw new Error(`Widget bundle "${fileName}" has invalid bundle.json`);
	}

	const formatVersion = bundleManifest.formatVersion;
	if (formatVersion !== 1) {
		throw new Error(
			`Unsupported widget bundle format version ${String(formatVersion)} in "${fileName}"`,
		);
	}

	const packageId = readOptionalText(bundleManifest.packageId);
	const packageVersion = readOptionalText(bundleManifest.packageVersion);
	if (!packageId || !packageVersion) {
		throw new Error(
			`Widget bundle "${fileName}" is missing packageId or packageVersion`,
		);
	}

	const rawWidgets = bundleManifest.widgets;
	if (!Array.isArray(rawWidgets) || rawWidgets.length === 0) {
		throw new Error(`Widget bundle "${fileName}" contains no widgets`);
	}

	const widgets: PackageWidgetEntry[] = [];
	for (const entry of rawWidgets) {
		if (!isRecord(entry)) {
			throw new Error(`Widget bundle "${fileName}" contains an invalid widget`);
		}
		const id = readOptionalText(entry.id);
		const name = readOptionalText(entry.name);
		const description =
			typeof entry.description === "string" ? entry.description : "";
		if (!id || !name) {
			throw new Error(
				`Widget bundle "${fileName}" has a widget missing id or name`,
			);
		}
		const contractPath =
			readOptionalText(entry.contract) ?? `widgets/${id}/contract.json`;
		const contractBytes = files[contractPath];
		if (!contractBytes) {
			throw new Error(`Widget bundle "${fileName}" is missing ${contractPath}`);
		}
		let contract: WidgetContract;
		try {
			contract = JSON.parse(strFromU8(contractBytes)) as WidgetContract;
		} catch {
			throw new Error(
				`Widget bundle "${fileName}" has invalid JSON in ${contractPath}`,
			);
		}
		if (!isRecord(contract) || contract.id !== id) {
			throw new Error(
				`Widget "${id}" contract id does not match entry id in "${fileName}"`,
			);
		}
		widgets.push({
			id,
			name,
			description,
			contract,
			keywords: [],
		});
	}

	return {
		fileName,
		bytes,
		size: bytes.byteLength,
		sha256: await sha256Hex(bytes),
		packageId,
		packageVersion,
		widgets,
	};
}

function stripSkillFrontmatter(markdown: string): string {
	const normalized = markdown.replace(/\r\n/g, "\n");
	if (!normalized.startsWith("---\n")) return normalized.trim();
	const end = normalized.indexOf("\n---\n", 4);
	if (end < 0) return normalized.trim();
	return normalized.slice(end + 5).trim();
}

function normalizeArchiveEntries(
	raw: Record<string, Uint8Array>,
): Record<string, Uint8Array> {
	const cleaned: Record<string, Uint8Array> = {};
	const paths: string[] = [];
	for (const [name, data] of Object.entries(raw)) {
		if (!name || name.endsWith("/")) continue;
		const normalized = name.replace(/^\.\//, "");
		if (
			normalized.startsWith("__MACOSX/") ||
			normalized.split("/").some((segment) => segment.startsWith("._"))
		) {
			continue;
		}
		cleaned[normalized] = data;
		paths.push(normalized);
	}

	if (paths.length === 0) return cleaned;
	const firstSlash = paths[0]?.indexOf("/") ?? -1;
	if (firstSlash <= 0) return cleaned;

	const prefix = paths[0]?.slice(0, firstSlash + 1) ?? "";
	if (!paths.every((path) => path.startsWith(prefix))) {
		return cleaned;
	}

	const unwrapped: Record<string, Uint8Array> = {};
	for (const [name, data] of Object.entries(cleaned)) {
		unwrapped[name.slice(prefix.length)] = data;
	}
	return unwrapped;
}

export async function inspectPackageArchive(
	bytes: Uint8Array,
	fileName: string,
): Promise<ExtractedPackageArchive> {
	let rawFiles: Record<string, Uint8Array>;
	try {
		rawFiles = unzipBounded(bytes, fileName);
	} catch (error) {
		throw new Error(
			`Failed to read package archive "${fileName}": ${
				error instanceof Error ? error.message : String(error)
			}`,
		);
	}

	const files = normalizeArchiveEntries(rawFiles);
	const entryNames = Object.keys(files).sort();

	let manifest: ParsedUploadManifest | undefined;
	let manifestSource: "manifest.json" | "flow-like.toml" | undefined;
	if (files["manifest.json"]) {
		manifest = parsePackageManifestText(
			strFromU8(files["manifest.json"]),
			"json",
		);
		manifestSource = "manifest.json";
	} else if (files["flow-like.toml"]) {
		manifest = parsePackageManifestText(
			strFromU8(files["flow-like.toml"]),
			"toml",
		);
		manifestSource = "flow-like.toml";
	}

	if (manifest?.skills?.length) {
		const remainingMissing: string[] = [];
		const resolvedSkills = manifest.skills.map((skill) => {
			if (skill.instructions) return skill;
			const relativePath =
				skill.instructionsFile ?? `skills/${skill.name}/SKILL.md`;
			const fileBytes = files[relativePath];
			if (!fileBytes) {
				remainingMissing.push(skill.name);
				return skill;
			}
			const body = stripSkillFrontmatter(strFromU8(fileBytes));
			if (!body) {
				remainingMissing.push(skill.name);
				return skill;
			}
			return {
				...skill,
				instructionsFile: relativePath,
				instructions: body,
			};
		});
		manifest = {
			...manifest,
			skills: resolvedSkills,
			missingSkillInstructions:
				remainingMissing.length > 0 ? remainingMissing : undefined,
		};
	}

	const wasmName =
		(files["node.wasm"] ? "node.wasm" : undefined) ??
		entryNames.find((name) => name.toLowerCase().endsWith(".wasm"));
	let wasm: { fileName: string; bytes: Uint8Array } | undefined;
	if (wasmName && files[wasmName]) {
		const wasmBytes = files[wasmName];
		if (!isValidWasmBinary(wasmBytes)) {
			throw new Error(
				`"${wasmName}" inside "${fileName}" is not a valid WASM binary`,
			);
		}
		wasm = { fileName: wasmName, bytes: wasmBytes };
	}

	const bundleName =
		(files["widgets.flwb"] ? "widgets.flwb" : undefined) ??
		entryNames.find((name) => name.toLowerCase().endsWith(".flwb"));
	const widgetBundle =
		bundleName && files[bundleName]
			? await inspectWidgetBundle(files[bundleName], bundleName)
			: undefined;

	if (!manifest && !wasm && !widgetBundle) {
		throw new Error(
			`Archive "${fileName}" does not contain a .wasm binary, .flwb widget bundle, or manifest`,
		);
	}

	return {
		fileName,
		manifest,
		manifestSource,
		wasm,
		widgetBundle,
	};
}

function serializeArchiveManifest(
	manifest: PackageManifest,
	hasWasm: boolean,
	hasWidgetBundle: boolean,
): Record<string, unknown> {
	const permissions = manifest.permissions;
	return {
		manifest_version: manifest.skills?.length
			? 3
			: manifest.manifestVersion || 2,
		id: manifest.id,
		name: manifest.name,
		version: manifest.version,
		description: manifest.description,
		authors: manifest.authors ?? [],
		...(manifest.license ? { license: manifest.license } : {}),
		...(manifest.repository ? { repository: manifest.repository } : {}),
		...(manifest.homepage ? { homepage: manifest.homepage } : {}),
		permissions: {
			memory: permissions?.memory ?? MemoryTier.Standard,
			timeout: permissions?.timeout ?? TimeoutTier.Standard,
			network: {
				allowed_hosts: permissions?.network?.allowedHosts ?? [],
			},
			oauth_scopes: (permissions?.oauthScopes ?? []).map((scope) => ({
				provider: scope.provider,
				scopes: scope.scopes,
				reason: scope.reason,
				required: scope.required,
			})),
		},
		keywords: manifest.keywords ?? [],
		...(manifest.primaryCategory
			? { primary_category: manifest.primaryCategory }
			: {}),
		...(manifest.secondaryCategory
			? { secondary_category: manifest.secondaryCategory }
			: {}),
		...(manifest.minFlowLikeVersion
			? { min_flow_like_version: manifest.minFlowLikeVersion }
			: {}),
		...(hasWasm ? { wasm_path: "node.wasm" } : {}),
		...(hasWidgetBundle ? { widget_bundle_path: "widgets.flwb" } : {}),
		...(manifest.widgetBundleHash
			? { widget_bundle_hash: manifest.widgetBundleHash }
			: {}),
		...(manifest.widgets?.length ? { widgets: manifest.widgets } : {}),
		...(manifest.skills?.length
			? {
					skills: manifest.skills.map((skill) => ({
						name: skill.name,
						description: skill.description,
						...(skill.instructionsFile
							? { instructions_file: skill.instructionsFile }
							: {}),
						...(skill.instructions ? { instructions: skill.instructions } : {}),
						tools: skill.tools ?? [],
					})),
				}
			: {}),
		metadata: stripWithheldFlag(manifest.metadata) ?? {},
	};
}

export function buildPackageArchive({
	manifest,
	wasmBytes,
	widgetBundleBytes,
}: {
	manifest: PackageManifest;
	wasmBytes?: Uint8Array;
	widgetBundleBytes?: Uint8Array;
}): Uint8Array {
	const files: Record<string, Uint8Array | [Uint8Array, { level: 0 }]> = {
		"manifest.json": strToU8(
			JSON.stringify(
				serializeArchiveManifest(
					manifest,
					Boolean(wasmBytes),
					Boolean(widgetBundleBytes),
				),
				null,
				2,
			),
		),
	};
	if (wasmBytes) {
		files["node.wasm"] = [wasmBytes, { level: 0 }];
	}
	if (widgetBundleBytes) {
		files["widgets.flwb"] = [widgetBundleBytes, { level: 0 }];
	}
	return zipSync(files);
}

export function buildPublishWireManifest(
	input: BuildPublishWireManifestInput,
): Record<string, unknown> {
	const skills = input.skills ?? [];
	const widgets = input.widgetBundle?.widgets ?? [];
	const allowedHosts = (input.allowedHosts ?? [])
		.map((host) => host.trim())
		.filter(Boolean);
	const keywords = (input.keywords ?? [])
		.map((keyword) => keyword.trim())
		.filter(Boolean);

	return {
		manifest_version: skills.length > 0 ? 3 : 2,
		id: input.id.trim(),
		name: input.name.trim(),
		version: input.version.trim(),
		description: input.description.trim(),
		authors: input.authors ?? [],
		...(readOptionalText(input.license)
			? { license: readOptionalText(input.license) }
			: {}),
		...(readOptionalText(input.repository)
			? { repository: readOptionalText(input.repository) }
			: {}),
		...(readOptionalText(input.homepage)
			? { homepage: readOptionalText(input.homepage) }
			: {}),
		permissions: {
			memory: input.memoryTier,
			timeout: input.timeoutTier,
			network: {
				allowed_hosts: allowedHosts,
			},
			oauth_scopes: (input.oauthScopes ?? []).map((scope) => ({
				provider: scope.provider,
				scopes: scope.scopes,
				reason: scope.reason,
				required: scope.required,
			})),
		},
		keywords,
		...(input.primaryCategory
			? { primary_category: input.primaryCategory }
			: {}),
		...(input.secondaryCategory
			? { secondary_category: input.secondaryCategory }
			: {}),
		...(readOptionalText(input.minFlowLikeVersion)
			? { min_flow_like_version: readOptionalText(input.minFlowLikeVersion) }
			: {}),
		// Widget entries and their contracts stay verbatim (camelCase on the Rust wire).
		widgets: widgets.map((widget) => ({
			id: widget.id,
			name: widget.name,
			description: widget.description,
			contract: widget.contract,
			keywords: widget.keywords ?? [],
		})),
		...(input.widgetBundle
			? { widget_bundle_hash: input.widgetBundle.sha256 }
			: {}),
		...(skills.length > 0
			? {
					skills: skills.map((skill) => ({
						name: skill.name,
						description: skill.description,
						...(skill.instructionsFile
							? { instructions_file: skill.instructionsFile }
							: {}),
						...(skill.instructions ? { instructions: skill.instructions } : {}),
						tools: skill.tools ?? [],
					})),
				}
			: {}),
		metadata: stripWithheldFlag(input.metadata) ?? {},
	};
}

interface DownloadApiResponse {
	package_id: string;
	version: string;
	wasm_base64?: string;
	download_url?: string | null;
	manifest: PackageManifest;
	widget_bundle_download_url?: string | null;
}

async function fetchBinaryUrl(
	url: string,
	signal?: AbortSignal,
): Promise<Uint8Array> {
	const response = await fetch(url, { signal });
	if (!response.ok) {
		throw new Error(
			`Download failed (${response.status} ${response.statusText})`,
		);
	}
	return new Uint8Array(await response.arrayBuffer());
}

function decodeBase64Bytes(base64: string): Uint8Array {
	const binary = atob(base64);
	const bytes = new Uint8Array(binary.length);
	for (let index = 0; index < binary.length; index += 1) {
		bytes[index] = binary.charCodeAt(index);
	}
	return bytes;
}

export async function exportPackageVersionBundle({
	fetcher,
	profile,
	auth,
	packageId,
	version,
	signal,
	downloadBinary = fetchBinaryUrl,
}: ExportPackageVersionBundleOptions): Promise<{
	blob: Blob;
	fileName: string;
}> {
	const downloaded = await fetcher<DownloadApiResponse>(
		profile,
		"registry/download",
		{
			method: "POST",
			body: JSON.stringify({ package_id: packageId, version }),
			signal,
		},
		auth,
	);

	let wasmBytes: Uint8Array | undefined;
	if (downloaded.download_url) {
		wasmBytes = await downloadBinary(downloaded.download_url, signal);
	} else if (downloaded.wasm_base64) {
		wasmBytes = decodeBase64Bytes(downloaded.wasm_base64);
	}

	if (wasmBytes && !isValidWasmBinary(wasmBytes)) {
		throw new Error("Downloaded package binary is not a valid WASM file");
	}

	let widgetBundleBytes: Uint8Array | undefined;
	if (downloaded.widget_bundle_download_url) {
		widgetBundleBytes = await downloadBinary(
			downloaded.widget_bundle_download_url,
			signal,
		);
	}

	if (!wasmBytes && !widgetBundleBytes) {
		throw new Error(
			`Version ${version} of ${packageId} has no downloadable WASM binary or widget bundle`,
		);
	}

	const archiveBytes = buildPackageArchive({
		manifest: downloaded.manifest,
		wasmBytes,
		widgetBundleBytes,
	});
	return {
		blob: new Blob([new Uint8Array(archiveBytes)], { type: "application/zip" }),
		fileName: `${packageId}-v${downloaded.version || version}.zip`,
	};
}

export function triggerBrowserDownload(blob: Blob, fileName: string): void {
	const url = URL.createObjectURL(blob);
	const anchor = document.createElement("a");
	anchor.href = url;
	anchor.download = fileName;
	anchor.style.display = "none";
	document.body.appendChild(anchor);
	anchor.click();
	anchor.remove();
	setTimeout(() => URL.revokeObjectURL(url), 1000);
}

interface UploadUrlApiResponse {
	upload_url: string;
	expires_in_secs: number;
	widget_bundle_upload_url?: string | null;
}

interface PublishApiResponse {
	success: boolean;
	package_id: string;
	version: string;
	message?: string;
}

export async function publishPackageFromBrowser({
	fetcher,
	profile,
	auth,
	manifestWire,
	releaseNotes,
	wasm,
	widgetBundle,
	onProgress,
	signal,
	uploadFile = uploadToSignedUrl,
}: PublishPackageFromBrowserOptions): Promise<PublishPackageResult> {
	const id = String(manifestWire.id ?? "");
	const version = String(manifestWire.version ?? "");

	if (!wasm && !widgetBundle) {
		throw new Error(
			"Attach a compiled .wasm binary or a .flwb widget bundle before publishing",
		);
	}

	onProgress?.({ stage: "requesting_urls", percent: 5 });
	const uploadTargets = await fetcher<UploadUrlApiResponse>(
		profile,
		"registry/upload-url",
		{
			method: "POST",
			body: JSON.stringify({
				id,
				version,
				widget_bundle: Boolean(widgetBundle),
			}),
			signal,
		},
		auth,
	);

	const totalBytes = (wasm?.bytes.byteLength ?? 0) + (widgetBundle?.size ?? 0);
	let completedBytes = 0;
	const reportUploadBytes = (
		stage: "uploading_wasm" | "uploading_widgets",
		loaded: number,
	) => {
		if (!onProgress) return;
		const ratio =
			totalBytes > 0 ? Math.min(1, (completedBytes + loaded) / totalBytes) : 1;
		onProgress({
			stage,
			percent: Math.round(10 + ratio * 75),
		});
	};

	if (wasm) {
		onProgress?.({ stage: "uploading_wasm", percent: 10 });
		await uploadFile(
			uploadTargets.upload_url,
			new Blob([new Uint8Array(wasm.bytes)], {
				type: "application/octet-stream",
			}),
			{
				contentType: "application/octet-stream",
				signal,
				onBytes: (loaded) => reportUploadBytes("uploading_wasm", loaded),
			},
		);
		completedBytes += wasm.bytes.byteLength;
	}

	if (widgetBundle) {
		if (!uploadTargets.widget_bundle_upload_url) {
			throw new Error(
				"The registry did not provide a widget bundle upload URL",
			);
		}
		onProgress?.({
			stage: "uploading_widgets",
			percent: wasm ? 55 : 10,
		});
		await uploadFile(
			uploadTargets.widget_bundle_upload_url,
			new Blob([new Uint8Array(widgetBundle.bytes)], {
				type: "application/octet-stream",
			}),
			{
				contentType: "application/octet-stream",
				signal,
				onBytes: (loaded) => reportUploadBytes("uploading_widgets", loaded),
			},
		);
		completedBytes += widgetBundle.size;
	}

	onProgress?.({ stage: "publishing", percent: 90 });
	const trimmedNotes = releaseNotes?.trim();
	const response = await fetcher<PublishApiResponse>(
		profile,
		"registry/publish",
		{
			method: "POST",
			body: JSON.stringify({
				manifest: manifestWire,
				...(trimmedNotes ? { release_notes: trimmedNotes } : {}),
			}),
			signal,
		},
		auth,
	);

	onProgress?.({ stage: "publishing", percent: 100 });
	return {
		packageId: response.package_id || id,
		version: response.version || version,
		message: response.message,
	};
}
