import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { verifyBoardCanvas } from "./verify-web.mjs";

// A valid module exporting one no-op start function. No Rust build is needed.
const wasm = Uint8Array.from([
	0, 97, 115, 109, 1, 0, 0, 0, 1, 4, 1, 96, 0, 0, 3, 2, 1, 0, 7, 9, 1, 5, 115,
	116, 97, 114, 116, 0, 0, 10, 4, 1, 2, 0, 11,
]);
const source = `
export class Handle { set_scene() {} set_fonts() {} stats() {} destroy() {} }
export function start() {}
export default async function init({ module_or_path = new URL('board_canvas_bg.wasm', import.meta.url) }) {
  return (await WebAssembly.instantiate(module_or_path)).instance.exports;
}
`;

async function fixture(t) {
	const directory = await mkdtemp(join(tmpdir(), "canvas-export-"));
	t.after(() => rm(directory, { recursive: true, force: true }));
	for (const [name, content] of Object.entries({
		"package.json": '{"type":"module"}',
		"board_canvas.js": source,
		"board_canvas_bg.wasm": wasm,
		"Inter-Regular.ttf": "font",
		"Inter-Medium.ttf": "font",
		"OFL-Inter.txt": "license",
	}))
		await writeFile(join(directory, name), content);
	return directory;
}

test("exported glue initializes its paired WASM module", async (t) => {
	assert.deepEqual(await verifyBoardCanvas(await fixture(t)), {
		wasmBytes: wasm.length,
	});
});

test("missing canvas assets and invalid WASM reject an incomplete export", async (t) => {
	for (const name of [
		"board_canvas.js",
		"board_canvas_bg.wasm",
		"Inter-Regular.ttf",
		"Inter-Medium.ttf",
		"OFL-Inter.txt",
	]) {
		const directory = await fixture(t);
		await rm(join(directory, name));
		await assert.rejects(verifyBoardCanvas(directory), /ENOENT/);
	}
	const directory = await fixture(t);
	await writeFile(
		join(directory, "board_canvas_bg.wasm"),
		"<html>fallback</html>",
	);
	await assert.rejects(verifyBoardCanvas(directory), WebAssembly.CompileError);
});

test("unrelated or mismatched generated JavaScript cannot pass", async (t) => {
	for (const replacement of [
		source.replace("board_canvas_bg.wasm", "old_canvas.wasm"),
		source.replace("set_fonts() {}", ""),
		source.replace(
			"return (await WebAssembly.instantiate(module_or_path)).instance.exports;",
			"throw new WebAssembly.LinkError('incompatible imports');",
		),
		source.replace(
			"return (await WebAssembly.instantiate(module_or_path)).instance.exports;",
			"return {};",
		),
	]) {
		const directory = await fixture(t);
		await writeFile(join(directory, "board_canvas.js"), replacement);
		await assert.rejects(verifyBoardCanvas(directory));
	}
});

test("invalid build parallelism fails before invoking a compiler", () => {
	for (const jobs of ["0", "-1", "1.5", "", "unbounded", "9007199254740992"]) {
		const result = spawnSync(
			process.execPath,
			[new URL("./build-web.mjs", import.meta.url).pathname],
			{
				env: {
					...process.env,
					CARGO_BUILD_JOBS: jobs,
					RUSTC: "must-not-run-rustc",
				},
				encoding: "utf8",
			},
		);
		assert.equal(result.status, 1);
		assert.match(result.stderr, /CARGO_BUILD_JOBS must be a positive integer/);
		assert.doesNotMatch(result.stderr, /spawnSync must-not-run-rustc/);
	}
});
