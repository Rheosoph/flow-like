const HEX = /^[a-f0-9]{64}$/;
const ID = /^[a-z][a-z0-9-]{0,40}$/;
const MODULE = /^(?:[\w-]+(?:\.[\w-]+)*\/)*[\w-]+(?:\.[\w-]+)*\.m?js$/;
const CANVAS = /^[\w-]{1,64}$/;

function fail(message) {
	throw new Error(`editors.lock.json: ${message}`);
}

function cdnRoot(value) {
	let url;
	try {
		url = new URL(value);
	} catch {
		fail(`cdn ${JSON.stringify(value)} is not a URL`);
	}
	if (
		url.protocol !== "https:" ||
		url.username ||
		url.password ||
		url.search ||
		url.hash ||
		!url.pathname.endsWith("/") ||
		url.href !== value
	)
		fail(`cdn ${value} must be a plain https:// URL ending in /`);
	return url;
}

export function validateLock(lock) {
	if (lock?.schema !== 1) fail("schema must be 1");
	cdnRoot(lock.cdn);
	if (typeof lock.commit !== "string" || !/^[a-f0-9]{40}$/.test(lock.commit))
		fail("commit must be a full flow-like-editors commit");
	const ids = Object.keys(lock.editors ?? {});
	if (!ids.length) fail("no editors are pinned");
	for (const id of ids) {
		const editor = lock.editors[id];
		const where = `editor ${id}`;
		if (!ID.test(id)) fail(`${where} has an invalid id`);
		if (!HEX.test(editor.fingerprint ?? ""))
			fail(`${where} has an invalid fingerprint`);
		if (typeof editor.label !== "string" || !editor.label.trim())
			fail(`${where} has no label`);
		if (!CANVAS.test(editor.canvasId ?? ""))
			fail(`${where} has an invalid canvasId`);
		if (
			!HEX.test(editor.runtime?.sha256 ?? "") ||
			!Number.isSafeInteger(editor.runtime?.size) ||
			editor.runtime.size < 1
		)
			fail(`${where} has an invalid runtime pin`);
		const modules = Object.entries(editor.modules ?? {});
		if (!modules.length) fail(`${where} pins no modules`);
		for (const [path, hash] of modules)
			if (!MODULE.test(path) || !HEX.test(hash))
				fail(`${where} pins an invalid module ${path}`);
		if (!editor.modules[editor.entry])
			fail(`${where} does not pin its entry ${editor.entry}`);
	}
	return lock;
}

export function editorBase(lock, id) {
	return `${lock.cdn}${id}/${lock.editors[id].fingerprint}/`;
}

export function subresourceIntegrity(hex) {
	return `sha256-${Buffer.from(hex, "hex").toString("base64")}`;
}
