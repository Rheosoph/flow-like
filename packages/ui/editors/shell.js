// Inlined into every generated editor page by build-shells.mjs, which appends
// `startEditorShell(window);`. The page is same-origin with the app, so the
// editor's postMessage origin checks hold, while its files come from the CDN
// base pinned in editors.lock.json.

const EDITOR_RUNTIME_CHANNEL = "flow-like-editor-runtime";
const EDITOR_CACHE = "flow-like-editors";
const EDITOR_STALL_MS = 30000;
const EDITOR_DOWNLOADS = 4;
const EDITOR_PROGRESS_MS = 120;

class EditorLoadError extends Error {
	constructor(code, message) {
		super(message);
		this.code = code;
	}
}

function editorHex(buffer) {
	return Array.from(new Uint8Array(buffer), (byte) =>
		byte.toString(16).padStart(2, "0"),
	).join("");
}

function editorIntegrity(hex) {
	const bytes = hex.match(/../g).map((pair) => Number.parseInt(pair, 16));
	return `sha256-${btoa(String.fromCharCode(...bytes))}`;
}

function editorLimit(concurrency) {
	let active = 0;
	const waiting = [];
	const next = () => {
		if (active >= concurrency || !waiting.length) return;
		active += 1;
		waiting.shift()();
	};
	return (task) =>
		new Promise((resolve, reject) => {
			waiting.push(() =>
				task()
					.then(resolve, reject)
					.finally(() => {
						active -= 1;
						next();
					}),
			);
			next();
		});
}

function editorRequestUrl(input, baseUri, RequestType) {
	try {
		const raw =
			RequestType && input instanceof RequestType ? input.url : String(input);
		return new URL(raw, baseUri).href;
	} catch {
		return null;
	}
}

function invalidManifest() {
	return new EditorLoadError("integrity", "The editor manifest is invalid.");
}

function createEditorLoader({
	config,
	fetch,
	openCache,
	subtle,
	decompression,
	online,
	report,
	timers,
}) {
	const files = new Map();
	const parts = new Map();
	const partBytes = new Map();
	const schedule = editorLimit(EDITOR_DOWNLOADS);
	const editorRoot = config.base.slice(
		0,
		config.base.lastIndexOf("/", config.base.length - 2) + 1,
	);
	let total = 0;
	let cachedBytes = 0;
	let reportedAt = Number.NEGATIVE_INFINITY;
	let runtime;
	let failure;
	let store;

	const cache = () => {
		store ??= Promise.resolve()
			.then(openCache)
			.catch(() => null);
		return store;
	};

	function fail(cause) {
		const error =
			cause instanceof EditorLoadError
				? cause
				: new EditorLoadError(
						"failed",
						String(cause?.message ?? cause ?? "The editor failed to load."),
					);
		if (!failure) {
			failure = error;
			report("runtime-error", { code: error.code, error: error.message });
		}
		return error;
	}

	function progress(force) {
		const now = timers.now();
		if (!force && now - reportedAt < EDITOR_PROGRESS_MS) return;
		reportedAt = now;
		let loaded = 0;
		for (const count of partBytes.values()) loaded += count;
		report("runtime-progress", {
			phase: "download",
			loaded,
			total,
			cached: cachedBytes,
		});
	}

	async function digest(bytes) {
		return editorHex(await subtle.digest("SHA-256", bytes));
	}

	function networkError(stalled) {
		if (!online()) return new EditorLoadError("offline", "You are offline.");
		return new EditorLoadError(
			"network",
			stalled ? "The editor download stalled." : "The editor download failed.",
		);
	}

	async function download(url, size, onBytes) {
		const controller = new AbortController();
		let stalled = false;
		let timer;
		const arm = () => {
			timers.clear(timer);
			timer = timers.set(() => {
				stalled = true;
				controller.abort();
			}, EDITOR_STALL_MS);
		};
		arm();
		try {
			let response;
			try {
				response = await fetch(url, {
					signal: controller.signal,
					credentials: "omit",
				});
			} catch {
				throw networkError(stalled);
			}
			if (!response.ok)
				throw new EditorLoadError(
					"unavailable",
					`The editor download server answered HTTP ${response.status}.`,
				);
			const bytes = new Uint8Array(size);
			let offset = 0;
			const append = (chunk) => {
				if (offset + chunk.byteLength > size)
					throw new EditorLoadError(
						"integrity",
						"The editor download is larger than expected.",
					);
				bytes.set(chunk, offset);
				offset += chunk.byteLength;
				onBytes(offset);
			};
			const reader = response.body?.getReader();
			if (!reader) {
				append(new Uint8Array(await response.arrayBuffer()));
			} else {
				for (;;) {
					let chunk;
					try {
						chunk = await reader.read();
					} catch {
						throw networkError(stalled);
					}
					if (chunk.done) break;
					append(chunk.value);
					arm();
				}
			}
			if (offset !== size)
				throw new EditorLoadError(
					"integrity",
					"The editor download has an unexpected size.",
				);
			return bytes.buffer;
		} finally {
			timers.clear(timer);
		}
	}

	async function fromCache(url, sha256, size) {
		const cached = await cache();
		if (!cached) return null;
		try {
			const hit = await cached.match(url);
			if (!hit) return null;
			const bytes = await hit.arrayBuffer();
			if (bytes.byteLength === size && (await digest(bytes)) === sha256)
				return bytes;
			await cached.delete(url);
		} catch {}
		return null;
	}

	async function load(path, sha256, size, onBytes) {
		const url = config.base + path;
		const cached = await fromCache(url, sha256, size);
		if (cached) {
			onBytes(size, true);
			return cached;
		}
		let lastError;
		for (let attempt = 0; attempt < 2; attempt++) {
			try {
				const bytes = await download(url, size, (count) =>
					onBytes(count, false),
				);
				if ((await digest(bytes)) !== sha256)
					throw new EditorLoadError(
						"integrity",
						"The editor download failed its integrity check.",
					);
				const target = await cache();
				target?.put(url, new Response(bytes)).catch(() => {});
				return bytes;
			} catch (error) {
				lastError = error;
				onBytes(0, false);
				if (error?.code === "offline") break;
			}
		}
		throw lastError;
	}

	async function pruneOlderBuilds() {
		const cached = await cache();
		if (!cached) return;
		try {
			for (const request of await cached.keys())
				if (
					request.url.startsWith(editorRoot) &&
					!request.url.startsWith(config.base)
				)
					await cached.delete(request);
		} catch {}
	}

	async function loadRuntime() {
		if (!subtle || !decompression)
			throw new EditorLoadError(
				"unsupported",
				"This browser cannot run the document editor.",
			);
		report("runtime-progress", { phase: "manifest" });
		const bytes = await load(
			"runtime.json",
			config.runtime.sha256,
			config.runtime.size,
			() => {},
		);
		let manifest;
		try {
			manifest = JSON.parse(new TextDecoder().decode(bytes));
		} catch {
			throw invalidManifest();
		}
		const listed = manifest?.files;
		const wasmParts = manifest?.wasm?.parts;
		if (
			!listed ||
			typeof listed !== "object" ||
			!Array.isArray(wasmParts) ||
			!wasmParts.length
		)
			throw invalidManifest();
		for (const [path, hash] of Object.entries(listed))
			if (typeof hash === "string" && /^[a-f0-9]{64}$/.test(hash))
				files.set(path, hash);
		for (const part of wasmParts) {
			if (
				typeof part?.file !== "string" ||
				files.get(part.file) !== part.sha256 ||
				!Number.isSafeInteger(part.byteLength) ||
				part.byteLength < 1
			)
				throw invalidManifest();
			total += part.byteLength;
			partBytes.set(part.file, 0);
		}
		for (const part of wasmParts) {
			const pending = schedule(() =>
				load(part.file, part.sha256, part.byteLength, (count, hit) => {
					partBytes.set(part.file, count);
					if (hit) cachedBytes += count;
					progress(hit || count === part.byteLength);
				}),
			).catch((cause) => {
				throw fail(cause);
			});
			pending.catch(() => {});
			parts.set(part.file, pending);
		}
		progress(true);
		Promise.all(parts.values()).then(
			() => {
				report("runtime-progress", { phase: "start" });
				void pruneOlderBuilds();
			},
			() => {},
		);
		return bytes;
	}

	function start() {
		runtime ??= loadRuntime().catch((cause) => {
			throw fail(cause);
		});
		return runtime;
	}

	function handle(url, init) {
		if (!url.startsWith(config.base)) return null;
		const path = url.slice(config.base.length);
		if (path === "runtime.json")
			return start().then(
				(bytes) =>
					new Response(bytes, {
						headers: { "content-type": "application/json" },
					}),
			);
		return start().then(() => {
			const part = parts.get(path);
			if (part) {
				parts.delete(path);
				return part.then(
					(bytes) =>
						new Response(bytes, {
							headers: { "content-type": "application/octet-stream" },
						}),
				);
			}
			const hash = files.get(path);
			if (!hash) return new Response(null, { status: 404 });
			return fetch(url, { ...init, integrity: editorIntegrity(hash) });
		});
	}

	return { start, handle, fail };
}

function startEditorShell(win) {
	const doc = win.document;
	const config = JSON.parse(doc.getElementById("flow-like-editor").textContent);
	const session = new URLSearchParams(win.location.search).get("session");
	const embedded = !!session && session.length <= 128 && win.parent !== win;
	const report = (type, detail) => {
		if (!embedded) return;
		win.parent.postMessage(
			{ ...detail, channel: EDITOR_RUNTIME_CHANNEL, session, type },
			win.location.origin,
		);
	};
	const base = doc.createElement("base");
	base.href = config.base;
	doc.head.prepend(base);

	const nativeFetch = win.fetch.bind(win);
	const online = () => win.navigator.onLine !== false;
	const loader = createEditorLoader({
		config,
		fetch: nativeFetch,
		openCache: () => win.caches?.open(EDITOR_CACHE) ?? null,
		subtle: win.crypto?.subtle,
		decompression: typeof win.DecompressionStream === "function",
		online,
		report,
		timers: {
			now: () => win.performance.now(),
			set: win.setTimeout.bind(win),
			clear: win.clearTimeout.bind(win),
		},
	});
	win.fetch = (input, init) => {
		const url = editorRequestUrl(input, doc.baseURI, win.Request);
		return (url && loader.handle(url, init)) || nativeFetch(input, init);
	};

	const worklet = win.AudioWorklet?.prototype;
	if (worklet?.addModule) {
		const addModule = worklet.addModule;
		worklet.addModule = function (moduleUrl, options) {
			const url = editorRequestUrl(moduleUrl, doc.baseURI);
			const pending = url && loader.handle(url);
			if (!pending) return addModule.call(this, moduleUrl, options);
			return pending
				.then((response) => {
					if (!response.ok)
						throw new Error(`The editor worklet ${url} is not published.`);
					return response.blob();
				})
				.then((script) => {
					const objectUrl = win.URL.createObjectURL(
						new win.Blob([script], { type: "text/javascript" }),
					);
					return addModule
						.call(this, objectUrl, options)
						.finally(() => win.URL.revokeObjectURL(objectUrl));
				});
		};
	}

	if (embedded) loader.start().catch(() => {});

	const appendEntry = () => {
		const script = doc.createElement("script");
		script.type = "module";
		script.crossOrigin = "anonymous";
		script.integrity = config.entryIntegrity;
		script.src = config.base + config.entry;
		script.onerror = () =>
			loader.fail(
				new EditorLoadError(
					online() ? "network" : "offline",
					"The editor code could not be loaded.",
				),
			);
		doc.body.append(script);
	};
	if (doc.readyState === "loading")
		doc.addEventListener("DOMContentLoaded", appendEntry, { once: true });
	else appendEntry();
}
