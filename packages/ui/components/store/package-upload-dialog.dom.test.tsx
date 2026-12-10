import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { webcrypto } from "node:crypto";
import { strToU8, zipSync } from "fflate";
import { Window } from "happy-dom";
import type { Root } from "react-dom/client";
import { buildPackageArchive } from "../../lib/package-transfer";
import {
	MemoryTier,
	type PackageManifest,
	PackageStatus,
	type RegistryEntry,
	TimeoutTier,
} from "../../lib/schema/wasm";
import type { GenericFetcher } from "../pages/store/store-package-detail";

const COLD_IMPORT_TIMEOUT_MS = 60_000;
const VALID_WASM = new Uint8Array([
	0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
]);

class MockPutXhr {
	static requests: Array<{ method: string; url: string; size: number }> = [];
	upload = {
		addEventListener: () => {},
	};
	private readonly listeners = new Map<string, Set<EventListener>>();
	status = 200;
	statusText = "OK";
	method = "";
	url = "";
	addEventListener(type: string, callback: EventListener) {
		let set = this.listeners.get(type);
		if (!set) {
			set = new Set();
			this.listeners.set(type, set);
		}
		set.add(callback);
	}
	private emit(type: string) {
		const event = new window.Event(type) as unknown as Event;
		for (const listener of this.listeners.get(type) ?? []) {
			listener(event);
		}
	}
	open(method: string, url: string) {
		this.method = method;
		this.url = url;
	}
	setRequestHeader() {}
	send(body: Blob) {
		MockPutXhr.requests.push({
			method: this.method,
			url: this.url,
			size: body.size,
		});
		queueMicrotask(() => this.emit("load"));
	}
	abort() {
		this.emit("abort");
	}
}

let window: Window;
let root: Root;
let host: HTMLElement;
let restoreGlobals: () => void;

beforeEach(async () => {
	MockPutXhr.requests = [];
	window = new Window({ url: "https://app.flow-like.com/store/packages" });
	const globals = {
		window,
		document: window.document,
		navigator: window.navigator,
		localStorage: window.localStorage,
		HTMLElement: window.HTMLElement,
		HTMLButtonElement: window.HTMLButtonElement,
		HTMLInputElement: window.HTMLInputElement,
		HTMLTextAreaElement: window.HTMLTextAreaElement,
		HTMLAnchorElement: window.HTMLAnchorElement,
		Element: window.Element,
		Text: window.Text,
		Document: window.Document,
		DocumentFragment: window.DocumentFragment,
		ShadowRoot: window.ShadowRoot,
		DOMRect: window.DOMRect,
		Range: window.Range,
		Selection: window.Selection,
		HTMLCollection: window.HTMLCollection,
		NodeList: window.NodeList,
		Node: window.Node,
		MutationObserver: window.MutationObserver,
		IntersectionObserver: window.IntersectionObserver,
		Event: window.Event,
		InputEvent: window.InputEvent,
		CustomEvent: window.CustomEvent,
		KeyboardEvent: window.KeyboardEvent,
		FocusEvent: window.FocusEvent,
		MouseEvent: window.MouseEvent,
		PointerEvent: window.PointerEvent,
		NodeFilter: window.NodeFilter,
		ResizeObserver: window.ResizeObserver,
		XMLHttpRequest: MockPutXhr,
		crypto: webcrypto,
		requestAnimationFrame: window.requestAnimationFrame.bind(window),
		cancelAnimationFrame: window.cancelAnimationFrame.bind(window),
		getComputedStyle: window.getComputedStyle.bind(window),
		matchMedia: window.matchMedia.bind(window),
		IS_REACT_ACT_ENVIRONMENT: true,
	};
	const descriptors = Object.keys(globals).map(
		(key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)] as const,
	);
	Object.assign(globalThis, globals);
	Object.assign(window, { SyntaxError, TypeError });
	restoreGlobals = () => {
		for (const [key, descriptor] of descriptors) {
			if (descriptor) Object.defineProperty(globalThis, key, descriptor);
			else Reflect.deleteProperty(globalThis, key);
		}
	};

	const { createRoot } = await import("react-dom/client");
	host = window.document.createElement("div") as unknown as HTMLElement;
	window.document.body.appendChild(host as never);
	root = createRoot(host);
});

afterEach(async () => {
	const { act } = await import("react");
	await act(() => root.unmount());
	await window.happyDOM.abort();
	restoreGlobals();
});

async function flush(ms = 20) {
	const { act } = await import("react");
	await act(async () => {
		await new Promise((resolve) => setTimeout(resolve, ms));
	});
}

async function until(check: () => boolean, label: string, attempts = 100) {
	for (let attempt = 0; attempt < attempts; attempt += 1) {
		if (check()) return;
		await flush(10);
	}
	throw new Error(
		`Timed out waiting for ${label}: ${window.document.body.textContent?.slice(0, 400)}`,
	);
}

function makeFlwb(id = "com.acme.tools", version = "1.2.0"): Uint8Array {
	const contract = {
		contractVersion: 2,
		id: "chart",
		inputs: { startDate: { type: "string" } },
	};
	return zipSync({
		"bundle.json": strToU8(
			JSON.stringify({
				formatVersion: 1,
				packageId: id,
				packageVersion: version,
				protocol: "flw/1",
				widgets: [
					{
						id: "chart",
						name: "Chart",
						description: "Sales chart",
						entry: "widgets/chart/index.html",
						contract: "widgets/chart/contract.json",
						entryHash: "sha256:abc",
					},
				],
				shared: [],
			}),
		),
		"widgets/chart/index.html": strToU8("<html></html>"),
		"widgets/chart/contract.json": strToU8(JSON.stringify(contract)),
	});
}

async function renderDialog(props: {
	existingEntry?: RegistryEntry;
	fetcher: GenericFetcher;
	onPublished?: (result: {
		packageId: string;
		version: string;
		isNewPackage: boolean;
	}) => void;
}) {
	const { act } = await import("react");
	const { QueryClient, QueryClientProvider } = await import(
		"@tanstack/react-query"
	);
	const { useBackendStore } = await import("../../state/backend-state");
	const { PackageUploadDialog } = await import("./package-upload-dialog");

	useBackendStore.getState().setBackend({
		profile: undefined,
		userState: {
			getSettingsProfile: async () => ({ hub_profile: { id: "hub" } }),
		},
		registryState: {},
	} as never);

	const client = new QueryClient({
		defaultOptions: { queries: { retry: false } },
	});

	await act(async () => {
		root.render(
			<QueryClientProvider client={client}>
				<PackageUploadDialog
					open
					onOpenChange={() => {}}
					existingEntry={props.existingEntry}
					fetcher={props.fetcher}
					auth={{
						isAuthenticated: true,
						user: {
							access_token: "token",
							profile: { sub: "user-1", name: "Alice" },
						},
					}}
					onPublished={props.onPublished}
				/>
			</QueryClientProvider>,
		);
	});
	await flush();
}

function attachFiles(files: File[]) {
	const input = window.document.body.querySelector(
		'input[type="file"]',
	) as unknown as HTMLInputElement | null;
	if (!input) throw new Error("File input not found");
	Object.defineProperty(input, "files", {
		value: files,
		configurable: true,
	});
	input.dispatchEvent(new window.Event("change", { bubbles: true }) as never);
}

function submitButton(): HTMLButtonElement {
	const buttons = Array.from(
		window.document.body.querySelectorAll("button"),
	) as unknown as HTMLButtonElement[];
	const found = buttons.find(
		(btn) =>
			btn.textContent?.includes("Upload & publish") ||
			btn.textContent?.includes("Upload version"),
	);
	if (!found) throw new Error("Submit button not found");
	return found;
}

describe("PackageUploadDialog", () => {
	test(
		"auto-fills from exported .zip and publishes wasm + widget bundle",
		async () => {
			const calls: Array<{ path: string; body?: Record<string, unknown> }> = [];
			const published: Array<unknown> = [];
			const fetcher = (async (_profile, path, options) => {
				const body =
					typeof options?.body === "string"
						? (JSON.parse(options.body) as Record<string, unknown>)
						: undefined;
				calls.push({ path, body });
				if (path === "registry/upload-url") {
					return {
						upload_url: "https://storage.test/wasm",
						expires_in_secs: 3600,
						widget_bundle_upload_url: "https://storage.test/widgets",
					};
				}
				if (path === "registry/publish") {
					return {
						success: true,
						package_id: "com.acme.tools",
						version: "1.2.0",
					};
				}
				throw new Error(`Unexpected ${path}`);
			}) as GenericFetcher;

			await renderDialog({
				fetcher,
				onPublished: (res) => published.push(res),
			});

			const manifest: PackageManifest = {
				manifestVersion: 2,
				id: "com.acme.tools",
				name: "Acme Tools",
				version: "1.2.0",
				description: "Portable tools",
				authors: [],
				keywords: ["tools"],
				permissions: {
					memory: MemoryTier.Heavy,
					timeout: TimeoutTier.Extended,
					network: {
						httpEnabled: false,
						allowedHosts: ["api.acme.dev"],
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
			};

			const zipBytes = buildPackageArchive({
				manifest,
				wasmBytes: VALID_WASM,
				widgetBundleBytes: makeFlwb("com.acme.tools", "1.2.0"),
			});
			const file = new File(
				[new Uint8Array(zipBytes)],
				"com.acme.tools-v1.2.0.zip",
				{
					type: "application/zip",
				},
			);
			const { act } = await import("react");
			await act(async () => {
				attachFiles([file]);
			});

			await until(
				() => !submitButton().disabled,
				"submit button to enable after .zip extraction",
			);

			const idInput = window.document.body.querySelector(
				"#upload-package-id",
			) as unknown as HTMLInputElement | null;
			const versionInput = window.document.body.querySelector(
				"#upload-package-version",
			) as unknown as HTMLInputElement | null;
			expect(idInput?.value).toBe("com.acme.tools");
			expect(versionInput?.value).toBe("1.2.0");

			await act(async () => {
				submitButton().click();
			});
			await until(() => published.length === 1, "publish completion");

			expect(MockPutXhr.requests).toHaveLength(2);
			expect(calls.map((c) => c.path)).toEqual([
				"registry/upload-url",
				"registry/publish",
			]);
			const publishManifest = calls[1]?.body?.manifest as Record<
				string,
				unknown
			>;
			expect(publishManifest.id).toBe("com.acme.tools");
			expect(
				(publishManifest.widgets as Array<Record<string, unknown>>)[0]
					?.contract,
			).toEqual({
				contractVersion: 2,
				id: "chart",
				inputs: { startDate: { type: "string" } },
			});
			expect(published[0]).toEqual({
				packageId: "com.acme.tools",
				version: "1.2.0",
				isNewPackage: true,
			});
		},
		COLD_IMPORT_TIMEOUT_MS,
	);

	test(
		"existingEntry mode locks ID, bumps patch version, and uploads a bare .wasm",
		async () => {
			const calls: Array<{ path: string; body?: Record<string, unknown> }> = [];
			const published: Array<unknown> = [];
			const entry: RegistryEntry = {
				id: "com.acme.existing",
				manifest: {
					manifestVersion: 2,
					id: "com.acme.existing",
					name: "Existing Package",
					version: "1.0.0",
					description: "Existing description",
					authors: [],
					keywords: [],
					permissions: {
						memory: MemoryTier.Standard,
						timeout: TimeoutTier.Standard,
						network: {
							httpEnabled: false,
							allowedHosts: [],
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
						version: "1.0.0",
						wasmHash: "abc",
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

			const fetcher = (async (_profile, path, options) => {
				const body =
					typeof options?.body === "string"
						? (JSON.parse(options.body) as Record<string, unknown>)
						: undefined;
				calls.push({ path, body });
				if (path === "registry/upload-url") {
					return {
						upload_url: "https://storage.test/wasm",
						expires_in_secs: 3600,
					};
				}
				if (path === "registry/publish") {
					return {
						success: true,
						package_id: "com.acme.existing",
						version: "1.0.1",
					};
				}
				throw new Error(`Unexpected ${path}`);
			}) as GenericFetcher;

			await renderDialog({
				existingEntry: entry,
				fetcher,
				onPublished: (res) => published.push(res),
			});

			const idInput = window.document.body.querySelector(
				"#upload-package-id",
			) as unknown as HTMLInputElement | null;
			const versionInput = window.document.body.querySelector(
				"#upload-package-version",
			) as unknown as HTMLInputElement | null;
			expect(idInput?.disabled).toBe(true);
			expect(idInput?.value).toBe("com.acme.existing");
			expect(versionInput?.value).toBe("1.0.1");

			const wasmFile = new File([VALID_WASM], "node.wasm", {
				type: "application/wasm",
			});
			const { act } = await import("react");
			await act(async () => {
				attachFiles([wasmFile]);
			});
			await until(() => !submitButton().disabled, "submit button to enable");

			await act(async () => {
				submitButton().click();
			});
			await until(() => published.length === 1, "publish completion");

			expect(MockPutXhr.requests).toHaveLength(1);
			expect(calls[0]?.body).toEqual({
				id: "com.acme.existing",
				version: "1.0.1",
				widget_bundle: false,
			});
			expect(published[0]).toEqual({
				packageId: "com.acme.existing",
				version: "1.0.1",
				isNewPackage: false,
			});
		},
		COLD_IMPORT_TIMEOUT_MS,
	);

	test(
		"rejects invalid wasm and flags flwb packageId/version mismatch",
		async () => {
			await renderDialog({
				fetcher: (async () => ({})) as GenericFetcher,
			});

			const { act } = await import("react");
			const badWasm = new File(
				[new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8])],
				"broken.wasm",
			);
			await act(async () => {
				attachFiles([badWasm]);
			});
			await until(
				() =>
					window.document.body.textContent?.includes(
						"is not a valid compiled WASM module",
					) ?? false,
				"invalid wasm alert",
			);
			expect(submitButton().disabled).toBe(true);

			const flwb = new File(
				[new Uint8Array(makeFlwb("com.other.pkg", "9.9.9"))],
				"widgets.flwb",
			);
			await act(async () => {
				attachFiles([flwb]);
			});
			await until(
				() =>
					window.document.body.textContent?.includes(
						"Widget bundle targets com.other.pkg v9.9.9",
					) ?? false,
				"widget bundle mismatch alert",
			);

			const versionInput = window.document.body.querySelector(
				"#upload-package-version",
			) as unknown as HTMLInputElement | null;
			expect(versionInput?.value).toBe("0.1.0");
			expect(submitButton().disabled).toBe(true);
		},
		COLD_IMPORT_TIMEOUT_MS,
	);
});
