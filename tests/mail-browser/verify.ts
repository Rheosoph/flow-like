/**
 * Checks the mail reader's HTML handling in real engines (happy-dom can't run DOMPurify):
 * Chromium, and WebKit as the macOS and iOS app windows use it.
 *
 *   bun tests/mail-browser/verify.ts [screenshot folder]
 */
import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type Browser, type Page, chromium, webkit } from "playwright";
import puppeteer from "puppeteer";

const shots = process.argv[2];
const directory = await mkdtemp(join(tmpdir(), "flow-like-mail-browser-"));
const build = await Bun.build({
	entrypoints: [join(import.meta.dir, "main.tsx")],
	outdir: directory,
	target: "browser",
	format: "esm",
	splitting: true,
	define: { "process.env.NODE_ENV": JSON.stringify("production") },
	plugins: [
		{
			name: "no-text-editor",
			setup(builder) {
				builder.onResolve({ filter: /\/ui\/text-editor$/ }, () => ({
					path: "text-editor",
					namespace: "stub",
				}));
				builder.onLoad({ filter: /.*/, namespace: "stub" }, () => ({
					contents: "export function TextEditor() { return null; }",
					loader: "js",
				}));
			},
		},
	],
});
assert.ok(build.success, build.logs.join("\n"));

const remoteRequests: string[] = [];
const server = Bun.serve({
	hostname: "127.0.0.1",
	port: 0,
	async fetch(request) {
		const path = new URL(request.url).pathname;
		if (path === "/")
			return new Response(
				`<!doctype html><html><head><meta charset="utf-8"><link rel="icon" href="data:,"><style>.block{display:block}.w-full{width:100%}.border{border:1px solid #d4d4d8}.rounded-lg{border-radius:8px}.bg-white{background:#fff}</style></head><body style="margin:0;background:#e5e7eb"><div id="app"></div><script type="module" src="/main.js"></script></body></html>`,
				{ headers: { "Content-Type": "text/html" } },
			);
		const file = Bun.file(join(directory, path));
		return (await file.exists())
			? new Response(file)
			: new Response("missing", { status: 404 });
	},
});

interface Summary {
	html: string;
	blockedRemote: boolean | null;
	scripts: { nonce: string | null; reader: boolean }[];
	forbidden: number;
	metas: string[];
	csp: string;
	handlers: string[];
	links: {
		id: string;
		href: string | null;
		target: string | null;
		rel: string | null;
	}[];
	images: { id: string; src: string | null; srcset: string | null }[];
	styles: (string | null)[];
	styleAttributes: (string | null)[];
	tableBackground: string | null | undefined;
	wrapper: {
		bgcolor: string | null | undefined;
		style: string | null | undefined;
	};
}

interface Results {
	supported: boolean;
	cspLocal: { html: string };
	cspRemote: { html: string };
	hostile: Summary;
	remote: Summary;
	remoteAllowed: Summary;
	cid: Summary;
	body: Summary;
}

function checkDocuments(results: Results) {
	assert.equal(results.supported, true, "the sanitizer works in a real engine");

	const { hostile } = results;
	assert.equal(hostile.scripts.length, 1, "no script of the mail survives");
	const [reader] = hostile.scripts;
	assert.ok(
		reader?.reader && reader.nonce,
		"the reader's own script carries the nonce",
	);
	assert.ok(
		hostile.csp.includes(`script-src 'nonce-${reader.nonce}'`),
		"the CSP lets the reader's script run and nothing else",
	);
	assert.notEqual(
		results.cid.scripts[0]?.nonce,
		reader.nonce,
		"every document gets its own nonce",
	);
	assert.equal(
		hostile.forbidden,
		0,
		"no frame, form, object, link or base survives",
	);
	assert.deepEqual(hostile.handlers, [], "no event handler survives");
	assert.deepEqual(hostile.metas, ["utf-8", "Content-Security-Policy"]);
	assert.match(hostile.csp, /default-src 'none'/);
	assert.doesNotMatch(hostile.html, /javascript:/i);
	assert.doesNotMatch(hostile.html, /evil\.example/);
	const web = hostile.links.find((link) => link.id === "web");
	assert.deepEqual(web, {
		id: "web",
		href: "https://example.com/a",
		target: "_blank",
		rel: "noopener noreferrer",
	});
	assert.equal(
		hostile.links.find((link) => link.id === "mail")?.href,
		"mailto:anna@example.com",
	);

	const { remote, remoteAllowed } = results;
	assert.equal(remote.blockedRemote, true);
	assert.doesNotMatch(
		remote.html,
		/tracker\.example/,
		"nothing points at the tracker",
	);
	assert.doesNotMatch(remote.html, /@import/);
	assert.equal(remote.images.find((image) => image.id === "pixel")?.src, null);
	assert.equal(
		remote.images.find((image) => image.id === "srcset")?.srcset,
		null,
	);
	assert.ok(
		remote.images
			.find((image) => image.id === "srcset")
			?.src?.startsWith("data:"),
	);
	assert.equal(remote.tableBackground, null);
	assert.ok(
		remote.styleAttributes.some(
			(style) => style?.includes("color:red") && style.includes("none"),
		),
		`an inline style keeps its look without the web image: ${remote.styleAttributes.join(" | ")}`,
	);
	assert.match(remote.csp, /img-src data: blob:;/);
	assert.match(
		results.cspLocal.html,
		/img-src data: blob: asset: https:\/\/cdn\.example;/,
		"the kept pictures load from the desktop's asset: files and the hub's storage",
	);
	assert.match(
		results.cspRemote.html,
		/img-src \* data: blob: asset: https:\/\/cdn\.example;/,
	);

	assert.equal(remoteAllowed.blockedRemote, false);
	assert.equal(
		remoteAllowed.images.find((image) => image.id === "pixel")?.src,
		"https://tracker.example/open.gif",
	);
	assert.match(remoteAllowed.csp, /img-src \* data: blob:/);
	assert.doesNotMatch(
		remoteAllowed.html,
		/@import/,
		"style sheets never load, pictures or not",
	);

	const { cid } = results;
	assert.ok(
		cid.images
			.find((image) => image.id === "logo")
			?.src?.startsWith("data:image/png"),
	);
	assert.equal(cid.images.find((image) => image.id === "missing")?.src, null);
	assert.equal(cid.blockedRemote, false);

	const { body } = results;
	assert.equal(
		body.wrapper.style,
		"padding:16px;background-color:#fdf6e3;color:#123456",
		"the body's colours move to its wrapper as style, which divs honour",
	);
	assert.ok(
		body.styles.some((style) => style?.includes(".brand")),
		"the head's styles are kept",
	);
}

async function frameState(page: Page, name: string) {
	const outside = await page.evaluate((id) => {
		const frame = document.querySelector<HTMLIFrameElement>(
			`#frame-${id} iframe`,
		);
		return {
			height: frame?.getBoundingClientRect().height ?? 0,
			width: frame?.clientWidth ?? 0,
			sandbox: frame?.getAttribute("sandbox"),
			reachable: frame?.contentDocument != null,
		};
	}, name);
	const inside = await page
		.frameLocator(`#frame-${name} iframe`)
		.locator("html")
		.evaluate((root) => {
			const box = root.getBoundingClientRect();
			return {
				scale: Number(/scale\(([\d.]+)\)/.exec(root.style.transform)?.[1] ?? 1),
				contentHeight: box.height,
				scaledWidth: box.width,
				overflow: getComputedStyle(root).overflow,
				pwned: root.dataset.pwned ?? null,
			};
		});
	return { ...outside, ...inside };
}

async function waitForFrames(page: Page, engine: string) {
	const heights = () =>
		page.evaluate(() =>
			[...document.querySelectorAll("section")].map(
				(section) =>
					`${section.id}: ${section.querySelector("iframe")?.style.height}`,
			),
		);
	await page
		.waitForFunction(
			() =>
				[...document.querySelectorAll("iframe")].every(
					(frame) => frame.style.height !== "120px",
				),
			undefined,
			{ timeout: 10_000 },
		)
		.catch(async () => {
			throw new Error(
				`${engine}: a frame never told its height: ${(await heights()).join(", ")}`,
			);
		});
	await page.waitForTimeout(400);
}

async function checkFrames(page: Page, engine: string) {
	const hostile = await frameState(page, "hostile");
	assert.equal(hostile.pwned, null, `${engine}: nothing in the mail ran`);
	assert.equal(hostile.sandbox, "allow-scripts");
	assert.equal(
		hostile.reachable,
		false,
		`${engine}: the mail's frame has an origin of its own`,
	);

	const tall = await frameState(page, "tall");
	assert.ok(
		tall.height > 900 && tall.height < 1100,
		`${engine}: a tall mail's frame is as tall as the mail (${tall.height})`,
	);
	assert.equal(tall.scale, 1, `${engine}: a narrow mail isn't shrunk`);

	const wide = await frameState(page, "wide");
	assert.ok(
		wide.scale > 0.45 && wide.scale < 0.5,
		`${engine}: a 720px mail shrinks to the 360px frame (${wide.scale})`,
	);
	assert.ok(
		wide.scaledWidth <= wide.width + 1,
		`${engine}: the shrunk mail fits the frame (${wide.scaledWidth} of ${wide.width})`,
	);
	assert.equal(
		wide.overflow,
		"hidden",
		`${engine}: the shrunk mail doesn't scroll sideways`,
	);
	assert.ok(
		wide.height > 130 && wide.height < 200,
		`${engine}: the shrunk mail's frame shrinks with it (${wide.height}, content ${wide.contentHeight})`,
	);

	const chart = await page
		.frameLocator("#frame-newsletter iframe")
		.locator("img[alt='chart']")
		.evaluate((image) => {
			const box = image.getBoundingClientRect();
			return box.width / box.height;
		});
	assert.ok(
		Math.abs(chart - 552 / 120) < 0.1,
		`${engine}: a picture keeps the size the mail gives it (${chart})`,
	);
	const background = await page
		.frameLocator("#frame-body iframe")
		.locator("body > div")
		.evaluate((element) => getComputedStyle(element).backgroundColor);
	assert.equal(
		background,
		"rgb(253, 246, 227)",
		`${engine}: the mail's background shows`,
	);

	const pages: string[] = [];
	page.context().on("page", (opened) => pages.push(opened.url()));
	await page.frameLocator("#frame-hostile iframe").locator("#web").click();
	await page.frameLocator("#frame-hostile iframe").locator("#mail").click();
	await page.waitForTimeout(200);
	const opened = await page.evaluate(
		() => (window as unknown as { __opened: string[] }).__opened,
	);
	assert.deepEqual(
		opened,
		["https://example.com/a", "mailto:anna@example.com"],
		`${engine}: links open outside the app`,
	);
	assert.deepEqual(
		pages,
		[],
		`${engine}: the frame opens no window of its own`,
	);
	assert.equal(page.url(), `http://127.0.0.1:${server.port}/`);
}

async function run(engine: string, launch: () => Promise<Browser>) {
	const browser = await launch();
	try {
		const context = await browser.newContext({
			viewport: { width: 1200, height: 900 },
		});
		await context.addInitScript(() => {
			const opened: string[] = [];
			Object.assign(window, { __opened: opened });
			window.open = (url?: string | URL) => {
				opened.push(String(url));
				return null;
			};
		});
		await context.route(/^https?:\/\/(?!127\.0\.0\.1)/, (route) => {
			remoteRequests.push(`${engine} ${route.request().url()}`);
			return route.abort();
		});
		const page = await context.newPage();
		const errors: string[] = [];
		page.on("pageerror", (error) => errors.push(error.message));
		await page.goto(`http://127.0.0.1:${server.port}/`);
		await page.waitForFunction(() => window.__ready === true);
		checkDocuments((await page.evaluate(() => window.__mail)) as Results);
		await waitForFrames(page, engine);
		if (shots) {
			await mkdir(shots, { recursive: true });
			await page.screenshot({
				path: join(shots, `${engine}.png`),
				fullPage: true,
			});
		}
		await checkFrames(page, engine);
		const probe = /from accessing a frame at "null"/;
		assert.deepEqual(
			errors.filter((error) => !probe.test(error)),
			[],
			`${engine}: no page errors besides WebKit refusing the probe above`,
		);
		console.log(`ok ${engine}`);
	} finally {
		await browser.close();
	}
}

try {
	await run("chromium", async () =>
		chromium.launch({ executablePath: await puppeteer.executablePath() }),
	);
	await run("webkit", () => webkit.launch());
	assert.deepEqual(remoteRequests, [], "no mail reached out to the web");
} finally {
	server.stop(true);
	await rm(directory, { recursive: true, force: true });
}
