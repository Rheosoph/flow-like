import { describe, expect, test } from "bun:test";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { ConfigEnv, UserConfig } from "vite";
import {
	contractTagForHtml,
	discoverWidgetEntries,
	flowLikeWidgets,
	isolationHeaderForRequest,
	widgetIdFromHtmlPath,
} from "../src/vite";
import { makeProjectFixture } from "./helpers";

const ENV: ConfigEnv = { command: "build", mode: "production" };

describe("discoverWidgetEntries", () => {
	test("finds src/widgets/*/index.html entrypoints", () => {
		const fixture = makeProjectFixture();
		const entries = discoverWidgetEntries(fixture.groupDir);
		expect(entries).toEqual([
			{
				id: "hello-widget",
				htmlPath: join(
					fixture.groupDir,
					"src",
					"widgets",
					"hello-widget",
					"index.html",
				),
			},
		]);
	});

	test("returns nothing outside a widget group", () => {
		expect(discoverWidgetEntries("/nonexistent")).toEqual([]);
	});
});

describe("widgetIdFromHtmlPath", () => {
	test("parses widget entry paths", () => {
		expect(
			widgetIdFromHtmlPath("/g", "/g/src/widgets/kpi-card/index.html"),
		).toBe("kpi-card");
		expect(widgetIdFromHtmlPath("/g", "/g/index.html")).toBeNull();
		expect(
			widgetIdFromHtmlPath("/g", "/g/src/widgets/kpi-card/other.html"),
		).toBeNull();
	});
});

describe("flowLikeWidgets", () => {
	test("config hook wires widget inputs and shared/ output names", () => {
		const fixture = makeProjectFixture();
		const plugin = flowLikeWidgets();
		const configHook = plugin.config as (
			config: UserConfig,
			env: ConfigEnv,
		) => UserConfig;
		const patch = configHook({ root: fixture.groupDir, base: "/" }, ENV);

		expect(patch.base).toBe("./");

		const rollup = patch.build?.rollupOptions;
		expect(rollup?.input).toEqual({
			"hello-widget": join(
				fixture.groupDir,
				"src",
				"widgets",
				"hello-widget",
				"index.html",
			),
		});
		const output = rollup?.output as Record<string, string>;
		expect(output.entryFileNames).toStartWith("shared/");
		expect(output.chunkFileNames).toStartWith("shared/");
		expect(output.assetFileNames).toStartWith("shared/");
	});

	test("contractTagForHtml injects the extracted contract for widget pages", () => {
		const fixture = makeProjectFixture();
		const htmlPath = join(
			fixture.groupDir,
			"src",
			"widgets",
			"hello-widget",
			"index.html",
		);
		const tag = contractTagForHtml(fixture.groupDir, htmlPath);
		expect(tag).not.toBeNull();
		expect(tag?.tag).toBe("script");
		expect(tag?.injectTo).toBe("head-prepend");
		expect(tag?.children).toContain("globalThis.__FLW_CONTRACT__");
		expect(tag?.children).toContain('"id":"hello-widget"');

		expect(
			contractTagForHtml(
				fixture.groupDir,
				join(fixture.groupDir, "index.html"),
			),
		).toBeNull();
	}, 60000);
});

describe("threads isolation in dev and preview", () => {
	const url = "/src/widgets/hello-widget/index.html";

	test("a widget without threads gets no isolation header", () => {
		const fixture = makeProjectFixture();
		expect(isolationHeaderForRequest(fixture.groupDir, url)).toBeNull();
	}, 60000);

	test("a widget declaring threads gets Document-Isolation-Policy on its document only", () => {
		const fixture = makeProjectFixture();
		writeFileSync(
			fixture.widgetConfigPath,
			readFileSync(fixture.widgetConfigPath, "utf8").replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: { workers: true, threads: true },',
			),
		);
		expect(isolationHeaderForRequest(fixture.groupDir, url)).toBe(
			"isolate-and-credentialless",
		);
		expect(isolationHeaderForRequest(fixture.groupDir, `${url}?t=1`)).toBe(
			"isolate-and-credentialless",
		);
		for (const other of [
			"/src/widgets/hello-widget/index.ts",
			"/src/widgets/hello-widget/widget.config.ts",
			"/shared/react-abc123.js",
			"/src/widgets/other/index.html",
			"/src/widgets/../hello-widget/index.html",
			"/",
		]) {
			expect(isolationHeaderForRequest(fixture.groupDir, other)).toBeNull();
		}
		expect(isolationHeaderForRequest(fixture.groupDir, undefined)).toBeNull();
	}, 60000);

	test("the dev and preview servers set the header through the plugin", () => {
		const fixture = makeProjectFixture();
		writeFileSync(
			fixture.widgetConfigPath,
			readFileSync(fixture.widgetConfigPath, "utf8").replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: { workers: true, threads: true },',
			),
		);
		const plugin = flowLikeWidgets();
		(plugin.config as (c: UserConfig, e: ConfigEnv) => UserConfig)(
			{ root: fixture.groupDir },
			ENV,
		);
		for (const hook of ["configureServer", "configurePreviewServer"] as const) {
			let middleware:
				| ((req: unknown, res: unknown, next: () => void) => void)
				| undefined;
			const server = {
				middlewares: {
					use: (fn: typeof middleware) => {
						middleware = fn;
					},
				},
			};
			(plugin[hook] as (server: unknown) => void)(server);
			const headers: Record<string, string> = {};
			let called = false;
			middleware?.(
				{ url: url },
				{
					setHeader: (name: string, value: string) => {
						headers[name] = value;
					},
				},
				() => {
					called = true;
				},
			);
			expect(called).toBe(true);
			expect(headers).toEqual({
				"Document-Isolation-Policy": "isolate-and-credentialless",
			});
		}
	}, 60000);
});
