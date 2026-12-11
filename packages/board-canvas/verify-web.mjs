import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

/** Load the exported JavaScript and WASM together without starting a browser canvas. */
export async function verifyBoardCanvas(directory) {
	const asset = (name) => resolve(directory, name);
	for (const name of [
		"Inter-Regular.ttf",
		"Inter-Medium.ttf",
		"OFL-Inter.txt",
	]) {
		assert(
			(await readFile(asset(name))).length > 0,
			`Empty canvas asset: ${name}`,
		);
	}
	const source = await readFile(asset("board_canvas.js"), "utf8");
	assert(
		source.includes("board_canvas_bg.wasm"),
		"Canvas glue has the wrong WASM URL",
	);
	const bytes = await readFile(asset("board_canvas_bg.wasm"));
	const compiled = await WebAssembly.compile(bytes);
	assert(
		WebAssembly.Module.exports(compiled).some(
			(entry) => entry.name === "start" && entry.kind === "function",
		),
		"Canvas WASM is missing start",
	);
	const glue = await import(pathToFileURL(asset("board_canvas.js")).href);
	assert.equal(
		typeof glue.default,
		"function",
		"Canvas glue is missing initialization",
	);
	assert.equal(typeof glue.start, "function", "Canvas glue is missing start");
	for (const method of ["set_scene", "set_fonts", "stats", "destroy"]) {
		assert.equal(
			typeof glue.Handle?.prototype[method],
			"function",
			`Canvas handle is missing ${method}`,
		);
	}
	const loaded = await glue.default({ module_or_path: bytes });
	assert.equal(
		typeof loaded.start,
		"function",
		"Canvas glue did not initialize WASM",
	);
	return { wasmBytes: bytes.length };
}

if (
	process.argv[1] &&
	import.meta.url === pathToFileURL(resolve(process.argv[1])).href
) {
	if (process.argv.length !== 3)
		throw new Error("Usage: node verify-web.mjs <board-canvas directory>");
	console.log(JSON.stringify(await verifyBoardCanvas(process.argv[2])));
}
