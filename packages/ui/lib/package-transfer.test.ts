import { describe, expect, test } from "bun:test";
import { webcrypto } from "node:crypto";
import { strToU8, zipSync } from "fflate";
import type { GenericFetcher } from "../components/pages/store/store-package-detail";
import {
	MAX_ARCHIVE_ENTRY_BYTES,
	MAX_PACKAGE_FILE_BYTES,
	assertFileSize,
	buildPackageArchive,
	buildPublishWireManifest,
	bumpPatchVersion,
	exportPackageVersionBundle,
	inspectPackageArchive,
	inspectWidgetBundle,
	isValidPackageId,
	isValidUploadVersion,
	isValidWasmBinary,
	manifestFromRegistryEntry,
	parsePackageManifestText,
	publishPackageFromBrowser,
} from "./package-transfer";
import {
	MemoryTier,
	type PackageManifest,
	PackageStatus,
	type RegistryEntry,
	TimeoutTier,
} from "./schema/wasm";

if (!globalThis.crypto?.subtle) {
	Object.assign(globalThis, { crypto: webcrypto });
}

const VALID_WASM = new Uint8Array([
	0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
]);

function makeWidgetBundleBytes(
	packageId = "com.acme.tools",
	packageVersion = "1.2.0",
): Uint8Array {
	const contract = {
		contractVersion: 2,
		id: "sales-chart",
		inputs: {
			startDate: { type: "string", default: "2026-01-01" },
		},
		events: {
			rowSelected: { payloadSchema: { type: "object" } },
		},
	};
	const bundleJson = {
		formatVersion: 1,
		packageId,
		packageVersion,
		protocol: "flw/1",
		widgets: [
			{
				id: "sales-chart",
				name: "Sales Chart",
				description: "Interactive sales chart",
				entry: "widgets/sales-chart/index.html",
				contract: "widgets/sales-chart/contract.json",
				entryHash: "sha256:abc",
			},
		],
		shared: [],
	};
	return zipSync({
		"bundle.json": strToU8(JSON.stringify(bundleJson)),
		"widgets/sales-chart/index.html": strToU8(
			"<html><body>chart</body></html>",
		),
		"widgets/sales-chart/contract.json": strToU8(JSON.stringify(contract)),
	});
}

describe("package-transfer validators", () => {
	test("isValidPackageId mirrors Rust widget_frame rules", () => {
		expect(isValidPackageId("com.acme.maps")).toBe(true);
		expect(isValidPackageId("my_pkg-1.v2")).toBe(true);
		expect(isValidPackageId("")).toBe(false);
		expect(isValidPackageId(".")).toBe(false);
		expect(isValidPackageId("..")).toBe(false);
		expect(isValidPackageId("com/acme")).toBe(false);
		expect(isValidPackageId("com acme")).toBe(false);
		expect(isValidPackageId("com;acme")).toBe(false);
	});

	test("isValidUploadVersion rejects path traversal and whitespace", () => {
		expect(isValidUploadVersion("0.1.0")).toBe(true);
		expect(isValidUploadVersion("1.2.3-alpha.1+build.4")).toBe(true);
		expect(isValidUploadVersion("")).toBe(false);
		expect(isValidUploadVersion("..")).toBe(false);
		expect(isValidUploadVersion("1..0")).toBe(false);
		expect(isValidUploadVersion("1.0/2")).toBe(false);
		expect(isValidUploadVersion("1.0\\2")).toBe(false);
		expect(isValidUploadVersion("1.0 0")).toBe(false);
		expect(isValidUploadVersion("1".repeat(129))).toBe(false);
	});

	test("isValidWasmBinary checks length and \\0asm magic", () => {
		expect(isValidWasmBinary(VALID_WASM)).toBe(true);
		expect(isValidWasmBinary(new Uint8Array([0x00, 0x61, 0x73, 0x6d]))).toBe(
			false,
		);
		expect(isValidWasmBinary(new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]))).toBe(
			false,
		);
	});

	test("bumpPatchVersion increments semver patch only", () => {
		expect(bumpPatchVersion("1.2.3")).toBe("1.2.4");
		expect(bumpPatchVersion("0.1.0")).toBe("0.1.1");
		expect(bumpPatchVersion("1.2.3-beta")).toBe("1.2.3-beta");
		expect(bumpPatchVersion("v1")).toBe("v1");
	});
});

describe("inspectWidgetBundle", () => {
	test("parses valid .flwb and keeps contract camelCase keys verbatim", async () => {
		const bytes = makeWidgetBundleBytes();
		const inspected = await inspectWidgetBundle(bytes, "widgets.flwb");
		expect(inspected.packageId).toBe("com.acme.tools");
		expect(inspected.packageVersion).toBe("1.2.0");
		expect(inspected.sha256).toMatch(/^[0-9a-f]{64}$/);
		expect(inspected.widgets).toHaveLength(1);
		expect(inspected.widgets[0]?.contract).toEqual({
			contractVersion: 2,
			id: "sales-chart",
			inputs: { startDate: { type: "string", default: "2026-01-01" } },
			events: { rowSelected: { payloadSchema: { type: "object" } } },
		});
	});

	test("rejects bundle without bundle.json or widgets", async () => {
		const emptyZip = zipSync({ "readme.txt": strToU8("hi") });
		await expect(inspectWidgetBundle(emptyZip, "bad.flwb")).rejects.toThrow(
			/bundle\.json/,
		);
		const noWidgets = zipSync({
			"bundle.json": strToU8(
				JSON.stringify({
					formatVersion: 1,
					packageId: "com.acme.tools",
					packageVersion: "1.0.0",
					widgets: [],
				}),
			),
		});
		await expect(inspectWidgetBundle(noWidgets, "empty.flwb")).rejects.toThrow(
			/contains no widgets/,
		);
	});
});

describe("parsePackageManifestText", () => {
	test("parses flow-like.toml with permissions, oauth_scopes, and skills", () => {
		const toml = `
manifest_version = 3
id = "com.acme.pdf"
name = "PDF Tools"
version = "0.2.0"
description = "Work with PDFs"
license = "Apache-2.0"
keywords = ["pdf", "docs"]
primary_category = "DOCUMENT_PROCESSING"

[permissions]
memory = "heavy"
timeout = "long_running"

[permissions.network]
allowed_hosts = ["api.acme.dev"]

[[permissions.oauth_scopes]]
provider = "google"
scopes = ["drive.readonly"]
reason = "Read Drive PDFs"
required = true

[[skills]]
name = "pdf-forms"
description = "Fill PDF forms"
tools = ["fill_form"]
`;
		const parsed = parsePackageManifestText(toml, "toml");
		expect(parsed.id).toBe("com.acme.pdf");
		expect(parsed.name).toBe("PDF Tools");
		expect(parsed.version).toBe("0.2.0");
		expect(parsed.memoryTier).toBe(MemoryTier.Heavy);
		expect(parsed.timeoutTier).toBe(TimeoutTier.LongRunning);
		expect(parsed.allowedHosts).toEqual(["api.acme.dev"]);
		expect(parsed.oauthScopes).toEqual([
			{
				provider: "google",
				scopes: ["drive.readonly"],
				reason: "Read Drive PDFs",
				required: true,
			},
		]);
		expect(parsed.missingSkillInstructions).toEqual(["pdf-forms"]);
	});

	test("parses manifest.json and strips nodes_withheld from metadata", () => {
		const json = JSON.stringify({
			id: "com.acme.json",
			name: "JSON Pkg",
			version: "1.0.0",
			description: "From JSON",
			permissions: {
				memory: "large",
				timeout: "extended",
				network: { allowedHosts: ["example.com"] },
			},
			metadata: { nodes_withheld: true, customKey: "kept" },
		});
		const parsed = parsePackageManifestText(json, "json");
		expect(parsed.memoryTier).toBe(MemoryTier.Large);
		expect(parsed.timeoutTier).toBe(TimeoutTier.Extended);
		expect(parsed.allowedHosts).toEqual(["example.com"]);
		expect(parsed.metadata).toEqual({ customKey: "kept" });
	});
});

describe("archive pack/unpack & wire manifest", () => {
	test("buildPackageArchive -> inspectPackageArchive round-trips wasm, flwb, and manifest", async () => {
		const flwb = makeWidgetBundleBytes("com.acme.tools", "1.2.0");
		const manifest: PackageManifest = {
			manifestVersion: 3,
			id: "com.acme.tools",
			name: "Acme Tools",
			version: "1.2.0",
			description: "Tools package",
			authors: [{ name: "Alice" }],
			keywords: ["tools"],
			permissions: {
				memory: MemoryTier.Heavy,
				timeout: TimeoutTier.Extended,
				network: {
					httpEnabled: true,
					allowedHosts: ["api.acme.com"],
					websocketEnabled: false,
					tcpEnabled: false,
					udpEnabled: false,
					dnsEnabled: false,
				},
				filesystem: {
					nodeStorage: false,
					userStorage: false,
					uploadDir: false,
					cacheDir: false,
				},
				oauthScopes: [
					{
						provider: "github",
						scopes: ["repo"],
						reason: "Read repos",
						required: true,
					},
				],
				variables: false,
				cache: false,
				streaming: false,
				a2ui: false,
				models: false,
			},
			skills: [
				{
					name: "triage",
					description: "Triage issues",
					instructionsFile: "skills/triage/SKILL.md",
					instructions: "1. Call list_issues",
					tools: ["list_issues"],
				},
			],
			metadata: { nodes_withheld: true, buildTag: "ci-42" },
		};

		const archive = buildPackageArchive({
			manifest,
			wasmBytes: VALID_WASM,
			widgetBundleBytes: flwb,
		});
		const extracted = await inspectPackageArchive(
			archive,
			"com.acme.tools-v1.2.0.zip",
		);
		expect(extracted.manifestSource).toBe("manifest.json");
		expect(extracted.wasm?.bytes).toEqual(VALID_WASM);
		expect(extracted.widgetBundle?.widgets).toHaveLength(1);
		expect(extracted.manifest?.metadata).toEqual({ buildTag: "ci-42" });
		expect(extracted.manifest?.skills?.[0]?.instructions).toBe(
			"1. Call list_issues",
		);

		const wire = buildPublishWireManifest({
			id: extracted.manifest?.id ?? "",
			name: extracted.manifest?.name ?? "",
			version: extracted.manifest?.version ?? "",
			description: extracted.manifest?.description ?? "",
			authors: extracted.manifest?.authors,
			keywords: extracted.manifest?.keywords,
			memoryTier: extracted.manifest?.memoryTier ?? MemoryTier.Standard,
			timeoutTier: extracted.manifest?.timeoutTier ?? TimeoutTier.Standard,
			allowedHosts: extracted.manifest?.allowedHosts,
			oauthScopes: extracted.manifest?.oauthScopes,
			skills: extracted.manifest?.skills,
			metadata: extracted.manifest?.metadata,
			widgetBundle: extracted.widgetBundle,
		});

		expect(wire.manifest_version).toBe(3);
		expect(wire.widget_bundle_hash).toBe(extracted.widgetBundle?.sha256);
		expect(wire.metadata).toEqual({ buildTag: "ci-42" });
		expect((wire.permissions as Record<string, unknown>).network).toEqual({
			allowed_hosts: ["api.acme.com"],
		});
		expect(
			(wire.widgets as Array<Record<string, unknown>>)[0]?.contract,
		).toEqual({
			contractVersion: 2,
			id: "sales-chart",
			inputs: { startDate: { type: "string", default: "2026-01-01" } },
			events: { rowSelected: { payloadSchema: { type: "object" } } },
		});
	});

	test("inspectPackageArchive embeds SKILL.md from wrapped directory", async () => {
		const wrapped = zipSync({
			"my-pkg/flow-like.toml": strToU8(`
manifest_version = 3
id = "com.acme.wrapped"
name = "Wrapped"
version = "0.1.0"
description = "Wrapped archive"

[[skills]]
name = "helper"
description = "Helper skill"
tools = ["run_helper"]
`),
			"my-pkg/skills/helper/SKILL.md": strToU8(
				"---\nname: helper\ndescription: Helper skill\n---\nUse run_helper.",
			),
			"my-pkg/target/node.wasm": VALID_WASM,
		});

		const extracted = await inspectPackageArchive(wrapped, "wrapped.zip");
		expect(extracted.manifestSource).toBe("flow-like.toml");
		expect(extracted.wasm?.fileName).toBe("target/node.wasm");
		expect(extracted.manifest?.missingSkillInstructions).toBeUndefined();
		expect(extracted.manifest?.skills?.[0]?.instructions).toBe(
			"Use run_helper.",
		);
	});

	test("inspectPackageArchive refuses entries that declare an oversized unpacked size", async () => {
		const archive = zipSync({ "node.wasm": VALID_WASM });
		const view = new DataView(archive.buffer, archive.byteOffset);
		let patched = false;
		for (let offset = 0; offset + 46 <= archive.byteLength; offset += 1) {
			if (view.getUint32(offset, true) === 0x02014b50) {
				view.setUint32(offset + 24, MAX_ARCHIVE_ENTRY_BYTES + 1, true);
				patched = true;
			}
		}
		expect(patched).toBe(true);
		await expect(inspectPackageArchive(archive, "bomb.zip")).rejects.toThrow(
			'Failed to read package archive "bomb.zip": entry "node.wasm" unpacks to more than 500 MiB',
		);
	});

	test("assertFileSize rejects files above the limit", () => {
		expect(() =>
			assertFileSize(
				{ name: "huge.zip", size: MAX_PACKAGE_FILE_BYTES + 1 },
				MAX_PACKAGE_FILE_BYTES,
			),
		).toThrow('"huge.zip" is 513 MiB, above the 512 MiB limit');
		expect(() =>
			assertFileSize(
				{ name: "ok.zip", size: MAX_PACKAGE_FILE_BYTES },
				MAX_PACKAGE_FILE_BYTES,
			),
		).not.toThrow();
	});

	test("manifestFromRegistryEntry uses entry id and latest non-yanked version", () => {
		const entry: RegistryEntry = {
			id: "com.acme.entry",
			manifest: {
				manifestVersion: 2,
				id: "com.acme.entry",
				name: "Entry",
				version: "1.0.0",
				description: "Desc",
				authors: [],
				keywords: ["a"],
				permissions: {
					memory: MemoryTier.Heavy,
					timeout: TimeoutTier.Standard,
					network: {
						httpEnabled: false,
						allowedHosts: ["api.example.com"],
						websocketEnabled: false,
						tcpEnabled: false,
						udpEnabled: false,
						dnsEnabled: false,
					},
					filesystem: {
						nodeStorage: false,
						userStorage: false,
						uploadDir: false,
						cacheDir: false,
					},
					oauthScopes: [],
					variables: false,
					cache: false,
					streaming: false,
					a2ui: false,
					models: false,
				},
				metadata: {},
			},
			nodes: [],
			versions: [
				{
					version: "1.1.0",
					wasmHash: "h",
					wasmSize: 8,
					publishedAt: "2026-10-02T00:00:00Z",
					yanked: true,
					status: PackageStatus.Active,
				},
				{
					version: "1.0.0",
					wasmHash: "h",
					wasmSize: 8,
					publishedAt: "2026-10-01T00:00:00Z",
					yanked: false,
					status: PackageStatus.Active,
				},
			],
			status: PackageStatus.Active,
			downloadCount: 0,
			createdAt: "2026-10-01T00:00:00Z",
			updatedAt: "2026-10-01T00:00:00Z",
			source: { type: "remote" },
			verified: false,
			price: 0,
			visibility: "private",
		};
		const parsed = manifestFromRegistryEntry(entry);
		expect(parsed.id).toBe("com.acme.entry");
		expect(parsed.memoryTier).toBe(MemoryTier.Heavy);
		expect(parsed.allowedHosts).toEqual(["api.example.com"]);
	});
});

describe("publishPackageFromBrowser & exportPackageVersionBundle", () => {
	test("publishPackageFromBrowser uploads artifacts then calls registry/publish", async () => {
		const calls: Array<{ path: string; body?: unknown }> = [];
		const uploaded: Array<{ url: string; size: number }> = [];
		const flwb = await inspectWidgetBundle(
			makeWidgetBundleBytes("com.acme.tools", "1.2.0"),
			"widgets.flwb",
		);
		const wire = buildPublishWireManifest({
			id: "com.acme.tools",
			name: "Acme Tools",
			version: "1.2.0",
			description: "Tools",
			memoryTier: MemoryTier.Standard,
			timeoutTier: TimeoutTier.Standard,
			widgetBundle: flwb,
		});

		const fetcher: GenericFetcher = (async (_profile, path, options) => {
			const body =
				typeof options?.body === "string"
					? JSON.parse(options.body)
					: undefined;
			calls.push({ path, body });
			if (path === "registry/upload-url") {
				return {
					upload_url: "https://storage.test/wasm",
					expires_in_secs: 3600,
					widget_bundle_upload_url: "https://storage.test/flwb",
				};
			}
			if (path === "registry/publish") {
				return {
					success: true,
					package_id: "com.acme.tools",
					version: "1.2.0",
					message: "Published",
				};
			}
			throw new Error(`Unexpected path ${path}`);
		}) as GenericFetcher;

		const result = await publishPackageFromBrowser({
			fetcher,
			profile: { id: "hub" } as never,
			manifestWire: wire,
			releaseNotes: "  Initial browser upload  ",
			wasm: { bytes: VALID_WASM, fileName: "node.wasm" },
			widgetBundle: flwb,
			uploadFile: async (url, file, opts) => {
				opts?.onBytes?.(file.size, file.size);
				uploaded.push({ url, size: file.size });
			},
		});

		expect(result).toEqual({
			packageId: "com.acme.tools",
			version: "1.2.0",
			message: "Published",
		});
		expect(uploaded).toEqual([
			{ url: "https://storage.test/wasm", size: VALID_WASM.byteLength },
			{ url: "https://storage.test/flwb", size: flwb.size },
		]);
		expect(calls.map((c) => c.path)).toEqual([
			"registry/upload-url",
			"registry/publish",
		]);
		expect(calls[1]?.body).toEqual({
			manifest: wire,
			release_notes: "Initial browser upload",
		});
	});

	test("exportPackageVersionBundle downloads wasm + flwb into a zip", async () => {
		const flwb = makeWidgetBundleBytes("com.acme.tools", "1.2.0");
		const fetcher: GenericFetcher = (async (_profile, path) => {
			expect(path).toBe("registry/download");
			return {
				package_id: "com.acme.tools",
				version: "1.2.0",
				download_url: "https://cdn.test/node.wasm",
				widget_bundle_download_url: "https://cdn.test/widgets.flwb",
				manifest: {
					manifestVersion: 2,
					id: "com.acme.tools",
					name: "Acme Tools",
					version: "1.2.0",
					description: "Tools",
					authors: [],
					keywords: [],
					permissions: {} as PackageManifest["permissions"],
					metadata: { nodes_withheld: true },
				},
			};
		}) as GenericFetcher;

		const { blob, fileName } = await exportPackageVersionBundle({
			fetcher,
			profile: { id: "hub" } as never,
			packageId: "com.acme.tools",
			version: "1.2.0",
			downloadBinary: async (url) =>
				url.endsWith(".wasm") ? VALID_WASM : flwb,
		});

		expect(fileName).toBe("com.acme.tools-v1.2.0.zip");
		const extracted = await inspectPackageArchive(
			new Uint8Array(await blob.arrayBuffer()),
			fileName,
		);
		expect(extracted.wasm?.bytes).toEqual(VALID_WASM);
		expect(extracted.widgetBundle?.widgets).toHaveLength(1);
		expect(extracted.manifest?.metadata).toEqual({});
	});
});
