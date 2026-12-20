import { describe, expect, test } from "bun:test";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { contractToJson } from "../src/contract-types";
import { buildCsp } from "../src/csp";
import { extractContract } from "../src/extract";
import { HELLO_WIDGET_CONFIG, tmpDir } from "./helpers";

describe("widget capabilities", () => {
	test("workers enable bundled fetches, never remote provider access", () => {
		const csp = buildCsp(null, {
			workers: true,
			media: true,
			wasm: true,
		});
		expect(csp).toContain("worker-src blob:");
		expect(csp).toContain(
			"media-src data: blob: 'self' flow-widget: http://flow-widget.localhost",
		);
		expect(csp).toContain(
			"connect-src data: blob: 'self' flow-widget: http://flow-widget.localhost;",
		);
		expect(csp).toContain("'wasm-unsafe-eval'");
		expect(csp).not.toContain("'unsafe-eval'");
		expect(csp).not.toContain("https:");
	});
	test("declarations are opt-in and survive contract extraction", () => {
		const path = join(tmpDir("widget-caps"), "widget.config.ts");
		writeFileSync(
			path,
			HELLO_WIDGET_CONFIG.replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: {workers:true,media:true,microphone:false},',
			),
		);
		const result = extractContract(path);
		expect(JSON.parse(contractToJson(result.contract)).capabilities).toEqual({
			workers: true,
			media: true,
			microphone: false,
		});
		expect(buildCsp(null)).toContain(
			"connect-src data: blob:; worker-src 'none'; media-src data: blob:",
		);
	});
	test("uploads is accepted and serialized after downloads", () => {
		const path = join(tmpDir("widget-caps-uploads"), "widget.config.ts");
		writeFileSync(
			path,
			HELLO_WIDGET_CONFIG.replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: {uploads:true,downloads:false,workers:true},',
			),
		);
		const json = contractToJson(extractContract(path).contract);
		expect(Object.keys(JSON.parse(json).capabilities)).toEqual([
			"workers",
			"downloads",
			"uploads",
		]);
		expect(json).toContain('"uploads": true');
		expect(buildCsp(null, { uploads: true })).toBe(buildCsp(null));
	});
	test("links is accepted and serialized between downloads and uploads", () => {
		const path = join(tmpDir("widget-caps-links"), "widget.config.ts");
		writeFileSync(
			path,
			HELLO_WIDGET_CONFIG.replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: {uploads:true,links:true,downloads:true},',
			),
		);
		const json = contractToJson(extractContract(path).contract);
		expect(Object.keys(JSON.parse(json).capabilities)).toEqual([
			"downloads",
			"links",
			"uploads",
		]);
		expect(json).toContain('"links": true');
		// popups are a sandbox flag; a packed document's <meta> CSP cannot carry sandbox
		expect(buildCsp(null, { links: true })).toBe(buildCsp(null));
	});
	test("storage is accepted and serialized after uploads", () => {
		const path = join(tmpDir("widget-caps-storage"), "widget.config.ts");
		writeFileSync(
			path,
			HELLO_WIDGET_CONFIG.replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: {storage:true,uploads:true,wasm:true},',
			),
		);
		const json = contractToJson(extractContract(path).contract);
		expect(Object.keys(JSON.parse(json).capabilities)).toEqual([
			"wasm",
			"uploads",
			"storage",
		]);
		expect(json).toContain('"storage": true');
		// the host keeps the data; the widget document's CSP does not change
		expect(buildCsp(null, { storage: true })).toBe(buildCsp(null));
	});
	test("realtime uses the host bridge and publishing requires a subscription", () => {
		const path = join(tmpDir("widget-caps-realtime"), "widget.config.ts");
		const extract = (capabilities: string) => {
			writeFileSync(
				path,
				HELLO_WIDGET_CONFIG.replace(
					'id: "hello-widget",',
					`id: "hello-widget", capabilities: {${capabilities}},`,
				),
			);
			return extractContract(path).contract;
		};
		const contract = extract(
			"realtimePeers:true,realtimePublish:true,realtime:true",
		);
		expect(
			Object.keys(JSON.parse(contractToJson(contract)).capabilities),
		).toEqual(["realtime", "realtimePublish", "realtimePeers"]);
		expect(buildCsp(null, contract.capabilities)).toBe(buildCsp(null));
		expect(() => extract("realtimePublish:true")).toThrow(
			"must also declare realtime",
		);
		expect(() => extract("realtimePeers:true")).not.toThrow();
	});
	test("rejects the removed resources capability", () => {
		const path = join(tmpDir("widget-caps-resources"), "widget.config.ts");
		writeFileSync(
			path,
			HELLO_WIDGET_CONFIG.replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: {resources:true},',
			),
		);
		expect(() => extractContract(path)).toThrow(/Invalid widget capability/);
		expect(buildCsp(null, { resources: true } as never)).toContain(
			"connect-src data: blob:;",
		);
	});
	test("rejects unknown permissions and CSP directive injection", () => {
		const path = join(tmpDir("widget-caps-bad"), "widget.config.ts");
		writeFileSync(
			path,
			HELLO_WIDGET_CONFIG.replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: {sameOrigin:true},',
			),
		);
		expect(() => extractContract(path)).toThrow("Invalid widget capability");
		for (const prefix of [
			"https://safe.example.org/; script-src *",
			"https://safe.example.org/ 'unsafe-eval'",
			"data:",
		])
			expect(() => buildCsp(prefix)).toThrow("Invalid widget CSP source");
	});
	test("host lists passed where capabilities belong grant nothing", () => {
		const csp = buildCsp(null, ["https://api.example.com"] as never);
		expect(csp).toContain("connect-src data: blob:;");
		expect(csp).not.toContain("api.example.com");
	});
	test("threads is accepted, serialized after storage and leaves the pack CSP alone", () => {
		const path = join(tmpDir("widget-caps-threads"), "widget.config.ts");
		writeFileSync(
			path,
			HELLO_WIDGET_CONFIG.replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: {threads:true,storage:true,workers:true,wasm:true},',
			),
		);
		const json = contractToJson(extractContract(path).contract);
		expect(Object.keys(JSON.parse(json).capabilities)).toEqual([
			"workers",
			"wasm",
			"storage",
			"threads",
		]);
		expect(json).toContain('"threads": true');
		// isolation is a response header of the host; a <meta> CSP cannot carry it
		expect(buildCsp(null, { workers: true, threads: true })).toBe(
			buildCsp(null, { workers: true }),
		);
	});
	test("threads needs workers", () => {
		const path = join(tmpDir("widget-caps-threads-bad"), "widget.config.ts");
		writeFileSync(
			path,
			HELLO_WIDGET_CONFIG.replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: {threads:true,wasm:true},',
			),
		);
		expect(() => extractContract(path)).toThrow(
			"declares threads and must also declare workers",
		);
		writeFileSync(
			path,
			HELLO_WIDGET_CONFIG.replace(
				'id: "hello-widget",',
				'id: "hello-widget", capabilities: {threads:false},',
			),
		);
		expect(() => extractContract(path)).not.toThrow();
	});
});
