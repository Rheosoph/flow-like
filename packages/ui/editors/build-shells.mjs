#!/usr/bin/env node
// Writes `public/editors/<id>/index.html` for the web and desktop apps from
// editors.lock.json. Each page loads its pinned editor from the CDN.
import { createHash } from "node:crypto";
import {
	existsSync,
	mkdirSync,
	readFileSync,
	readdirSync,
	rmSync,
	writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { editorBase, subresourceIntegrity, validateLock } from "./lock.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "../../..");
const APPS = ["web", "desktop"];

const STYLE =
	"html, body { width: 100%; height: 100%; margin: 0; overflow: hidden; background: #e6e6e6; } canvas { position: absolute; inset: 0; width: 100%; height: 100%; display: block; } #loading { position: absolute; inset: 0; display: grid; place-items: center; color: #555; font: 14px system-ui, sans-serif; pointer-events: none; }";

function cspHash(source) {
	return `'sha256-${createHash("sha256").update(source).digest("base64")}'`;
}

function escapeHtml(value) {
	return value.replace(
		/[&<>"']/g,
		(character) =>
			({
				"&": "&amp;",
				"<": "&lt;",
				">": "&gt;",
				'"': "&quot;",
				"'": "&#39;",
			})[character],
	);
}

function scriptJson(value) {
	return JSON.stringify(value).replace(/</g, "\\u003c");
}

export function shellScript() {
	const source = `${readFileSync(join(HERE, "shell.js"), "utf8")}\nstartEditorShell(window);\n`;
	if (/<\/script/i.test(source))
		throw new Error("shell.js must not contain a closing script tag");
	return source;
}

export function editorPage(lock, id, script = shellScript()) {
	const editor = lock.editors[id];
	const base = editorBase(lock, id);
	const cdn = new URL(lock.cdn).origin;
	const importMap = scriptJson({
		integrity: Object.fromEntries(
			Object.entries(editor.modules).map(([path, hash]) => [
				base + path,
				subresourceIntegrity(hash),
			]),
		),
	});
	const config = scriptJson({
		id,
		label: editor.label,
		base,
		entry: editor.entry,
		entryIntegrity: subresourceIntegrity(editor.modules[editor.entry]),
		runtime: editor.runtime,
	});
	const csp = [
		"default-src 'none'",
		`script-src ${cspHash(importMap)} ${cspHash(script)} ${cdn} blob: 'wasm-unsafe-eval'`,
		"style-src 'unsafe-inline'",
		`connect-src 'self' ${cdn}`,
		`img-src 'self' blob: data: ${cdn}`,
		`font-src 'self' data: ${cdn}`,
		`media-src 'self' blob: data: ${cdn}`,
		"worker-src 'self' blob:",
		`base-uri ${cdn}`,
		"form-action 'none'",
	].join("; ");
	const label = escapeHtml(editor.label);
	return `<!doctype html>
<html lang="en">
	<head>
		<meta charset="utf-8" />
		<meta name="viewport" content="width=device-width, initial-scale=1" />
		<meta http-equiv="Content-Security-Policy" content="${csp}" />
		<title>${label}</title>
		<style>${STYLE}</style>
		<script type="importmap">${importMap}</script>
		<script type="application/json" id="flow-like-editor">${config}</script>
		<script>${script}</script>
	</head>
	<body>
		<canvas id="${editor.canvasId}" aria-label="Document content"></canvas>
		<div id="loading" role="status">Loading ${label}…</div>
	</body>
</html>
`;
}

function writeIfChanged(path, contents) {
	if (existsSync(path) && readFileSync(path, "utf8") === contents) return;
	mkdirSync(dirname(path), { recursive: true });
	writeFileSync(path, contents);
}

export function buildShells(lock, outputs) {
	const script = shellScript();
	const ids = Object.keys(lock.editors);
	for (const output of outputs) {
		if (existsSync(output))
			for (const entry of readdirSync(output))
				if (!ids.includes(entry))
					rmSync(join(output, entry), { recursive: true, force: true });
		for (const id of ids)
			writeIfChanged(
				join(output, id, "index.html"),
				editorPage(lock, id, script),
			);
	}
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
	const lock = validateLock(
		JSON.parse(readFileSync(join(HERE, "editors.lock.json"), "utf8")),
	);
	buildShells(
		lock,
		APPS.map((app) => join(ROOT, "apps", app, "public/editors")),
	);
	console.log(
		`Editor pages for ${Object.keys(lock.editors).length} editors from flow-like-editors ${lock.commit.slice(0, 12)}`,
	);
}
