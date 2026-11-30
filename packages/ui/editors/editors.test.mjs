import assert from "node:assert/strict";
import { createHash, webcrypto } from "node:crypto";
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { buildShells, editorPage, shellScript } from "./build-shells.mjs";
import { editorBase, validateLock } from "./lock.mjs";
import { moduleHashes, pageDetails } from "./update-lock.mjs";

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const HEX = "a".repeat(64);
const lock = () => ({
	schema: 1,
	cdn: "https://cdn.example.com/editors/",
	repository: "https://github.com/example/editors",
	commit: "b".repeat(40),
	editors: {
		pdfcraft: {
			version: "1.0.0",
			fingerprint: "c".repeat(64),
			label: "Flows <PDF>",
			canvasId: "craft_canvas",
			runtime: { sha256: HEX, size: 10 },
			entry: "host.js",
			modules: { "host.js": HEX, "snippets/x-1/inline0.js": HEX },
		},
	},
});

test("the committed lock pins valid editor builds", () => {
	const committed = JSON.parse(
		readFileSync(new URL("./editors.lock.json", import.meta.url), "utf8"),
	);
	validateLock(committed);
	for (const id of Object.keys(committed.editors))
		assert.match(editorBase(committed, id), /^https:\/\/[^/]+\/editors\//);
});

test("the lock rejects unsafe roots, ids and module paths", () => {
	for (const mutate of [
		(value) => {
			value.cdn = "http://cdn.example.com/editors/";
		},
		(value) => {
			value.cdn = "https://cdn.example.com/editors";
		},
		(value) => {
			value.editors.pdfcraft.fingerprint = "../x";
		},
		(value) => {
			value.editors.pdfcraft.modules["../escape.js"] = HEX;
		},
		(value) => {
			value.editors.pdfcraft.entry = "missing.js";
		},
		(value) => {
			value.editors["Bad Id"] = value.editors.pdfcraft;
		},
	]) {
		const value = lock();
		mutate(value);
		assert.throws(() => validateLock(value), /editors\.lock\.json/);
	}
});

test("update-lock reads page details and keeps only executable modules", () => {
	assert.deepEqual(
		pageDetails(
			'<title> Flows Word </title><canvas id="wordcraft_canvas" aria-label="x">',
		),
		{ title: "Flows Word", canvasId: "wordcraft_canvas" },
	);
	assert.throws(() => pageDetails("<title>x</title>"));
	assert.deepEqual(
		Object.keys(
			moduleHashes({
				"host.js": HEX,
				"mcp.mjs": HEX,
				"craft.d.ts": HEX,
				"licenses/app.js": HEX,
				"craft.wasm.gz.000": HEX,
			}),
		),
		["host.js", "mcp.mjs"],
	);
});

test("editor pages allow exactly their inline scripts and the CDN", () => {
	const value = lock();
	const html = editorPage(value, "pdfcraft");
	const csp = /http-equiv="Content-Security-Policy" content="([^"]+)"/.exec(
		html,
	)[1];
	const inline = [
		...html.matchAll(/<script(?: type="importmap")?>([\s\S]*?)<\/script>/g),
	].map((match) => match[1]);
	assert.equal(inline.length, 2);
	for (const source of inline)
		assert.ok(
			csp.includes(
				`'sha256-${createHash("sha256").update(source).digest("base64")}'`,
			),
		);
	assert.match(csp, /script-src [^;]*https:\/\/cdn\.example\.com/);
	assert.match(csp, /base-uri https:\/\/cdn\.example\.com/);
	assert.doesNotMatch(csp, /script-src[^;]*unsafe-inline/);
	const importMap = JSON.parse(inline[0]);
	const base = editorBase(value, "pdfcraft");
	assert.equal(
		importMap.integrity[`${base}host.js`],
		`sha256-${Buffer.from(HEX, "hex").toString("base64")}`,
	);
	const config = JSON.parse(
		/<script type="application\/json" id="flow-like-editor">([^<]*)<\/script>/.exec(
			html,
		)[1],
	);
	assert.equal(config.base, base);
	assert.equal(config.entry, "host.js");
	assert.ok(html.includes("<title>Flows &lt;PDF&gt;</title>"));
	assert.ok(html.includes('<canvas id="craft_canvas"'));
	assert.ok(shellScript().trimEnd().endsWith("startEditorShell(window);"));
});

test("buildShells writes each editor and removes editors that are no longer pinned", () => {
	const output = join(mkdtempSync(join(tmpdir(), "editor-shells-")), "editors");
	mkdirSync(join(output, "retired"), { recursive: true });
	writeFileSync(join(output, "retired", "index.html"), "old");
	buildShells(lock(), [output]);
	assert.ok(existsSync(join(output, "pdfcraft", "index.html")));
	assert.ok(!existsSync(join(output, "retired")));
});

function loadShell() {
	const source = readFileSync(new URL("./shell.js", import.meta.url), "utf8");
	return new Function(
		`${source}\nreturn { createEditorLoader, EditorLoadError, editorIntegrity };`,
	)();
}

function fixture() {
	const parts = [Buffer.alloc(300, 1), Buffer.alloc(200, 2)];
	const files = {
		"craft.wasm.gz.000": sha256(parts[0]),
		"craft.wasm.gz.001": sha256(parts[1]),
		"audio-worklet.js": sha256(Buffer.from("worklet")),
	};
	const runtime = Buffer.from(
		JSON.stringify({
			files,
			wasm: {
				parts: parts.map((bytes, index) => ({
					file: `craft.wasm.gz.00${index}`,
					byteLength: bytes.length,
					sha256: sha256(bytes),
				})),
			},
		}),
	);
	const base = "https://cdn.example.com/editors/pdfcraft/fp/";
	const objects = new Map([
		[`${base}runtime.json`, runtime],
		[`${base}craft.wasm.gz.000`, parts[0]],
		[`${base}craft.wasm.gz.001`, parts[1]],
	]);
	return {
		base,
		parts,
		objects,
		config: {
			base,
			runtime: { sha256: sha256(runtime), size: runtime.length },
		},
	};
}

function memoryCache() {
	const entries = new Map();
	return {
		entries,
		match: async (url) => entries.get(url)?.clone(),
		put: async (url, response) => {
			entries.set(url, response);
		},
		delete: async (key) =>
			entries.delete(typeof key === "string" ? key : key.url),
		keys: async () => [...entries.keys()].map((url) => ({ url })),
	};
}

function harness({ respond, cache = memoryCache(), online = true } = {}) {
	const { createEditorLoader } = loadShell();
	const setup = fixture();
	const reports = [];
	const requests = [];
	const fetch = async (url, init = {}) => {
		requests.push({ url, integrity: init.integrity });
		const custom = respond?.(url, setup);
		if (custom) return custom;
		const body = setup.objects.get(url);
		return body ? new Response(body) : new Response(null, { status: 404 });
	};
	const loader = createEditorLoader({
		config: setup.config,
		fetch,
		openCache: () => cache,
		subtle: webcrypto.subtle,
		decompression: true,
		online: () => online,
		report: (type, detail) => reports.push({ type, ...detail }),
		timers: { now: () => 0, set: setTimeout, clear: clearTimeout },
	});
	return { loader, setup, reports, requests, cache };
}

async function settle() {
	for (let index = 0; index < 20; index++)
		await new Promise((resolve) => setImmediate(resolve));
}

test("the loader serves verified parts, reports progress and caches them", async () => {
	const { loader, setup, reports, cache } = harness();
	const runtime = await loader.handle(`${setup.base}runtime.json`);
	assert.equal(runtime.headers.get("content-type"), "application/json");
	const first = await loader.handle(`${setup.base}craft.wasm.gz.000`);
	assert.deepEqual(Buffer.from(await first.arrayBuffer()), setup.parts[0]);
	await loader.handle(`${setup.base}craft.wasm.gz.001`);
	await settle();
	assert.deepEqual(reports[0], { type: "runtime-progress", phase: "manifest" });
	const downloads = reports.filter((report) => report.phase === "download");
	assert.deepEqual(downloads.at(-1), {
		type: "runtime-progress",
		phase: "download",
		loaded: 500,
		total: 500,
		cached: 0,
	});
	assert.deepEqual(reports.at(-1), {
		type: "runtime-progress",
		phase: "start",
	});
	assert.equal(cache.entries.size, 3);
	assert.equal(loader.handle("https://elsewhere.example.com/x.js"), null);
	assert.equal((await loader.handle(`${setup.base}unlisted.js`)).status, 404);
});

test("a second load comes from the cache without network requests", async () => {
	const cache = memoryCache();
	const first = harness({ cache });
	await first.loader.handle(`${first.setup.base}runtime.json`);
	await first.loader.handle(`${first.setup.base}craft.wasm.gz.000`);
	await first.loader.handle(`${first.setup.base}craft.wasm.gz.001`);
	await settle();
	const second = harness({ cache });
	await second.loader.handle(`${second.setup.base}runtime.json`);
	await second.loader.handle(`${second.setup.base}craft.wasm.gz.001`);
	await settle();
	assert.equal(second.requests.length, 0);
	assert.equal(
		second.reports.filter((report) => report.phase === "download").at(-1)
			.cached,
		500,
	);
});

test("listed non-part files are fetched with their pinned integrity", async () => {
	const { loader, setup, requests } = harness({
		respond: (url) =>
			url.endsWith("audio-worklet.js") ? new Response("worklet") : undefined,
	});
	await loader.handle(`${setup.base}runtime.json`);
	await loader.handle(`${setup.base}audio-worklet.js`);
	assert.equal(
		requests.find((request) => request.url.endsWith("audio-worklet.js"))
			.integrity,
		`sha256-${createHash("sha256").update("worklet").digest("base64")}`,
	);
});

test("a corrupted part is retried once, then reported as an integrity failure", async () => {
	const { loader, setup, reports, requests } = harness({
		respond: (url) =>
			url.endsWith(".000") ? new Response(Buffer.alloc(300, 9)) : undefined,
	});
	await loader.handle(`${setup.base}runtime.json`);
	await assert.rejects(loader.handle(`${setup.base}craft.wasm.gz.000`), {
		code: "integrity",
	});
	assert.equal(
		requests.filter((request) => request.url.endsWith(".000")).length,
		2,
	);
	assert.deepEqual(
		reports.filter((report) => report.type === "runtime-error"),
		[
			{
				type: "runtime-error",
				code: "integrity",
				error: "The editor download failed its integrity check.",
			},
		],
	);
});

test("a changed runtime manifest fails before any part downloads", async () => {
	const { loader, setup, requests } = harness({
		respond: (url) =>
			url.endsWith("runtime.json") ? new Response("{}") : undefined,
	});
	await assert.rejects(loader.handle(`${setup.base}runtime.json`), {
		code: "integrity",
	});
	assert.ok(requests.every((request) => request.url.endsWith("runtime.json")));
});

test("server errors are reported as unavailable", async () => {
	const { loader, setup, reports } = harness({
		respond: (url) =>
			url.includes(".wasm.gz.")
				? new Response("down", { status: 503 })
				: undefined,
	});
	await loader.handle(`${setup.base}runtime.json`);
	await assert.rejects(loader.handle(`${setup.base}craft.wasm.gz.000`), {
		code: "unavailable",
	});
	assert.match(
		reports.find((report) => report.type === "runtime-error").error,
		/HTTP 503/,
	);
});

test("an offline download fails once without retrying", async () => {
	const { loader, setup, requests } = harness({
		online: false,
		respond: () => {
			throw new TypeError("Failed to fetch");
		},
	});
	await assert.rejects(loader.handle(`${setup.base}runtime.json`), {
		code: "offline",
	});
	assert.equal(requests.length, 1);
});

test("browsers without the required APIs are reported as unsupported", async () => {
	const { createEditorLoader } = loadShell();
	const reports = [];
	const loader = createEditorLoader({
		config: fixture().config,
		fetch: async () => new Response(null),
		openCache: () => null,
		subtle: undefined,
		decompression: false,
		online: () => true,
		report: (type, detail) => reports.push({ type, ...detail }),
		timers: { now: () => 0, set: setTimeout, clear: clearTimeout },
	});
	await assert.rejects(loader.start(), { code: "unsupported" });
	assert.equal(reports.at(-1).code, "unsupported");
});

test("a broken cache entry is replaced by a verified download", async () => {
	const cache = memoryCache();
	const { loader, setup, requests } = harness({ cache });
	await cache.put(`${setup.base}craft.wasm.gz.000`, new Response("bad"));
	await loader.handle(`${setup.base}runtime.json`);
	const part = await loader.handle(`${setup.base}craft.wasm.gz.000`);
	assert.deepEqual(Buffer.from(await part.arrayBuffer()), setup.parts[0]);
	assert.ok(requests.some((request) => request.url.endsWith(".000")));
});
