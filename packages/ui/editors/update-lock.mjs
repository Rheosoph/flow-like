#!/usr/bin/env node
// Pins the editors published by flow-like-editors.
// Usage: node packages/ui/editors/update-lock.mjs [<flow-like-editors commit>]
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { validateLock } from "./lock.mjs";

const LOCK_PATH = join(
	dirname(fileURLToPath(import.meta.url)),
	"editors.lock.json",
);
const USER_AGENT = "flow-like-editors-lock/1";

function sha256(bytes) {
	return createHash("sha256").update(bytes).digest("hex");
}

async function download(url) {
	const response = await fetch(url, {
		headers: { "user-agent": USER_AGENT },
		redirect: "error",
	});
	if (!response.ok)
		throw new Error(`GET ${url} failed with HTTP ${response.status}`);
	return Buffer.from(await response.arrayBuffer());
}

async function verified(url, expected) {
	const bytes = await download(url);
	const actual = sha256(bytes);
	if (actual !== expected)
		throw new Error(`${url} has SHA-256 ${actual}, expected ${expected}`);
	return bytes;
}

export function pageDetails(html) {
	const title = /<title>([^<]+)<\/title>/.exec(html)?.[1]?.trim();
	const canvasId = /<canvas\b[^>]*\bid="([\w-]+)"/.exec(html)?.[1];
	if (!title || !canvasId)
		throw new Error("The editor page has no <title> or canvas id");
	return { title, canvasId };
}

export function moduleHashes(files) {
	return Object.fromEntries(
		Object.entries(files)
			.filter(([path]) => /\.m?js$/.test(path) && !path.startsWith("licenses/"))
			.sort(([left], [right]) => left.localeCompare(right)),
	);
}

export async function buildLock(cdn, commit) {
	const index = JSON.parse(
		(
			await download(commit ? `${cdn}index/${commit}.json` : `${cdn}index.json`)
		).toString("utf8"),
	);
	const editors = {};
	for (const [id, entry] of Object.entries(index.editors).sort(
		([left], [right]) => left.localeCompare(right),
	)) {
		const base = `${cdn}${id}/${entry.fingerprint}/`;
		if (entry.base !== base)
			throw new Error(`${id}: index base ${entry.base} is not ${base}`);
		const runtimeBytes = await verified(
			`${base}runtime.json`,
			entry.runtime.sha256,
		);
		const runtime = JSON.parse(runtimeBytes.toString("utf8"));
		if (runtime.fingerprint !== entry.fingerprint)
			throw new Error(`${id}: runtime.json names another fingerprint`);
		const page = pageDetails(
			(
				await verified(`${base}index.html`, runtime.files["index.html"])
			).toString("utf8"),
		);
		editors[id] = {
			version: entry.version,
			fingerprint: entry.fingerprint,
			label: runtime.label ?? entry.label ?? page.title,
			canvasId: page.canvasId,
			...(runtime.extensions ? { extensions: runtime.extensions } : {}),
			...(runtime.maxBytes ? { maxBytes: runtime.maxBytes } : {}),
			runtime: { sha256: entry.runtime.sha256, size: runtimeBytes.length },
			entry: "host.js",
			modules: moduleHashes(runtime.files),
		};
	}
	return validateLock({
		schema: 1,
		cdn,
		repository: index.repository,
		commit: index.commit,
		editors,
	});
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
	const current = JSON.parse(readFileSync(LOCK_PATH, "utf8"));
	const lock = await buildLock(current.cdn, process.argv[2]);
	writeFileSync(LOCK_PATH, `${JSON.stringify(lock, null, "\t")}\n`);
	console.log(
		`Pinned ${Object.keys(lock.editors).length} editors from flow-like-editors ${lock.commit}`,
	);
}
