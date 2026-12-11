import { existsSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import type { Connect, HtmlTagDescriptor, Plugin } from "vite";
import {
	DOCUMENT_ISOLATION_POLICY_HEADER,
	WIDGET_DOCUMENT_ISOLATION_POLICY,
} from "./csp";
import { type ExtractResult, extractContract } from "./extract";
import { contractScriptContent } from "./inline";

export interface WidgetEntry {
	id: string;
	htmlPath: string;
}

/** Find `src/widgets/{id}/index.html` entrypoints of a framework group. */
export function discoverWidgetEntries(rootDir: string): WidgetEntry[] {
	const widgetsDir = join(rootDir, "src", "widgets");
	if (!existsSync(widgetsDir)) return [];
	const entries: WidgetEntry[] = [];
	for (const name of readdirSync(widgetsDir).sort()) {
		const dir = join(widgetsDir, name);
		if (!statSync(dir).isDirectory()) continue;
		const htmlPath = join(dir, "index.html");
		if (existsSync(htmlPath)) entries.push({ id: name, htmlPath });
	}
	return entries;
}

export function widgetIdFromHtmlPath(
	rootDir: string,
	filePath: string,
): string | null {
	const rel = relative(resolve(rootDir), resolve(filePath))
		.split(sep)
		.join("/");
	const match = /^src\/widgets\/([^/]+)\/index\.html$/.exec(rel);
	return match?.[1] ?? null;
}

const extractCache = new Map<
	string,
	{ mtimeMs: number; result: ExtractResult }
>();

function cachedExtract(configPath: string): ExtractResult {
	const mtimeMs = statSync(configPath).mtimeMs;
	const cached = extractCache.get(configPath);
	if (cached && cached.mtimeMs === mtimeMs) return cached.result;
	const result = extractContract(configPath);
	extractCache.set(configPath, { mtimeMs, result });
	return result;
}

/**
 * Contract script tag for a widget `index.html`, or `null` when the page is
 * not a widget entry (dev parity with `pack`, which re-injects the contract).
 */
export function contractTagForHtml(
	rootDir: string,
	htmlFilePath: string,
): HtmlTagDescriptor | null {
	const id = widgetIdFromHtmlPath(rootDir, htmlFilePath);
	if (!id) return null;
	const configPath = join(dirname(resolve(htmlFilePath)), "widget.config.ts");
	if (!existsSync(configPath)) return null;
	const { contract } = cachedExtract(configPath);
	return {
		tag: "script",
		children: contractScriptContent(contract),
		injectTo: "head-prepend",
	};
}

/**
 * Isolation header of a dev or preview request for a widget document: the
 * `Document-Isolation-Policy` value when the widget declares `threads`, so
 * local development matches what hosts serve once the viewer grants it.
 * Only the widget's own document gets it; chunks and assets stay as they are.
 */
export function isolationHeaderForRequest(
	rootDir: string,
	requestUrl: string | undefined,
): string | null {
	if (!requestUrl) return null;
	let pathname: string;
	try {
		pathname = decodeURIComponent(
			new URL(requestUrl, "http://localhost").pathname,
		);
	} catch {
		return null;
	}
	const match = /^\/src\/widgets\/([^/]+)\/index\.html$/.exec(pathname);
	if (!match?.[1]) return null;
	const configPath = join(
		resolve(rootDir),
		"src",
		"widgets",
		match[1],
		"widget.config.ts",
	);
	if (!existsSync(configPath)) return null;
	try {
		return cachedExtract(configPath).contract.capabilities?.threads === true
			? WIDGET_DOCUMENT_ISOLATION_POLICY
			: null;
	} catch {
		// The contract error surfaces through the HTML transform and `validate`.
		return null;
	}
}

function isolationMiddleware(root: () => string): Connect.NextHandleFunction {
	return (req, res, next) => {
		const isolation = isolationHeaderForRequest(root(), req.url);
		if (isolation) res.setHeader(DOCUMENT_ISOLATION_POLICY_HEADER, isolation);
		next();
	};
}

/**
 * Vite plugin for widget framework groups: discovers `src/widgets/{id}/index.html`
 * as build inputs (one entry per widget id), routes entry/chunk/asset output
 * into `shared/` so `pack` can collect deduplicated chunks, and injects the
 * extracted `__FLW_CONTRACT__` script during dev/build.
 *
 * `base` is forced relative: the bundle is served below a per-package prefix
 * (`flow-widget://localhost/{package}/{hash}/`, `widget-assets/{package}/{version}/`),
 * so a root-absolute base sends lazy-chunk CSS preloads, CSS `url()`s and
 * imported asset URLs to the host root, where they 404 and fall outside the
 * widget CSP.
 */
export function flowLikeWidgets(): Plugin {
	let root = process.cwd();
	return {
		name: "flow-like-widgets",
		config(userConfig) {
			root = resolve(userConfig.root ?? process.cwd());
			const entries = discoverWidgetEntries(root);
			if (entries.length === 0) return {};
			return {
				base: "./",
				build: {
					rollupOptions: {
						input: Object.fromEntries(
							entries.map((entry) => [entry.id, entry.htmlPath]),
						),
						output: {
							entryFileNames: "shared/[name]-[hash].js",
							chunkFileNames: "shared/[name]-[hash].js",
							assetFileNames: "shared/[name]-[hash][extname]",
						},
					},
				},
			};
		},
		configureServer(server) {
			server.middlewares.use(isolationMiddleware(() => root));
		},
		configurePreviewServer(server) {
			server.middlewares.use(isolationMiddleware(() => root));
		},
		transformIndexHtml: {
			order: "pre",
			handler(html, ctx) {
				const tag = contractTagForHtml(root, ctx.filename);
				if (!tag) return;
				return { html, tags: [tag] };
			},
		},
	};
}
