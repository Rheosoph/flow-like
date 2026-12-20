import DOMPurify from "dompurify";
import { isRecord } from "../../../lib/response-shape";

export interface MailHtmlOptions {
	/** Signed URLs of the mail's inline images, by content id. */
	readonly inline: ReadonlyMap<string, string>;
	/** Load images and backgrounds from the web, which tells the sender the mail was opened. */
	readonly remote: boolean;
}

export interface MailHtmlDocument {
	/** A whole document for an iframe's `srcdoc`. */
	readonly html: string;
	/** Something from the web was left out because `remote` is off. */
	readonly blockedRemote: boolean;
}

const URL_ATTRIBUTES = ["src", "background", "poster"] as const;
/** A `bgcolor` or `text` value: a name, `#hex` or a colour function, nothing that ends the rule. */
const COLOR = /^[#\w\s(),.%-]+$/;
/** The room around the mail, on its wrapper so the mail's own background fills the frame. */
const MAIL_PADDING = "padding:16px";
const REMOTE_URL = /^\s*(?:https?:)?\/\//i;
const CID_URL = /^\s*cid:(.+)$/i;
const CSS_REMOTE = /url\(\s*['"]?\s*(?:https?:)?\/\//i;
const CSS_REMOTE_ALL = /url\(\s*['"]?\s*(?:https?:)?\/\/[^)]*\)/gi;
const CSS_IMPORT = /@import[^;]*;?/gi;

const FORBIDDEN_TAGS = [
	"script",
	"iframe",
	"frame",
	"frameset",
	"object",
	"embed",
	"applet",
	"form",
	"input",
	"button",
	"textarea",
	"select",
	"link",
	"meta",
	"base",
];

const BASE_STYLE = `
html { color-scheme: light; }
body {
	margin: 0;
	background: #ffffff;
	color: #1f2328;
	font: 14px/1.55 -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
	overflow-wrap: break-word;
}
img:not([height]) { max-width: 100%; height: auto; }
pre { white-space: pre-wrap; }
blockquote { margin: 0 0 0 8px; padding-left: 12px; border-left: 3px solid #d0d7de; color: #57606a; }
a { color: #0969da; }
`;

/**
 * The mail's frame has an origin of its own, so nothing in it can reach the app; only the
 * reader's own script runs there (the CSP lets nothing else). No forms, popups or navigation.
 * Same-origin and no scripts won't do: WebKit then runs no listener in it, not even the app's.
 */
export const MAIL_FRAME_SANDBOX = "allow-scripts";

const FRAME_MESSAGE = "flow-like:mail-frame";
/** Wide newsletters shrink to fit, but not past where their text stops being readable. */
const MIN_SCALE = 0.45;
const MAX_FRAME_HEIGHT = 100_000;
const OPENABLE = /^(?:https?:|mailto:)/i;

/**
 * Runs in the frame: a mail wider than the frame is laid out at its own width and scaled down
 * (a transform measures the same in every engine, `zoom` doesn't), its height goes to the
 * reader on every change, and a link goes to the reader to open outside the app.
 */
const FRAME_SCRIPT = `(() => {
	const kind = ${JSON.stringify(FRAME_MESSAGE)};
	const openable = ${OPENABLE.toString()};
	const root = document.documentElement;
	let height = -1;
	const post = (message) => parent.postMessage(Object.assign({ kind }, message), "*");
	const fit = () => {
		Object.assign(root.style, { width: "", transform: "", transformOrigin: "", overflow: "" });
		const width = root.clientWidth;
		const wrapper = document.body.firstElementChild;
		const end = wrapper ? parseFloat(getComputedStyle(wrapper).paddingRight) || 0 : 0;
		const content = root.scrollWidth > width ? root.scrollWidth + end : root.scrollWidth;
		if (width > 0 && content > width) {
			const scale = Math.max(${MIN_SCALE}, width / content);
			Object.assign(root.style, {
				width: content + "px",
				transform: "scale(" + scale + ")",
				transformOrigin: "0 0",
				overflow: content * scale <= width + 1 ? "hidden" : "",
			});
		}
		const next = Math.ceil(root.getBoundingClientRect().height);
		if (next !== height) {
			height = next;
			post({ height: next });
		}
	};
	document.addEventListener("click", (event) => {
		const anchor = event.target instanceof Element ? event.target.closest("a[href]") : null;
		if (!anchor) return;
		event.preventDefault();
		const href = anchor.getAttribute("href") || "";
		if (openable.test(href)) post({ open: href });
	});
	addEventListener("message", (event) => {
		if (event.source !== parent || event.data !== kind) return;
		height = -1;
		fit();
	});
	document.addEventListener("load", fit, true);
	document.addEventListener("error", fit, true);
	addEventListener("resize", fit);
	addEventListener("load", fit);
	if (document.fonts) document.fonts.ready.then(fit);
	fit();
})();`;

/** Asks a mail's frame for its height again, for a reader that started listening late. */
export function askMailFrame(frame: Window | null | undefined) {
	frame?.postMessage(FRAME_MESSAGE, "*");
}

export type MailFrameMessage =
	| { readonly height: number }
	| { readonly open: string };

/** A message from a mail's frame, or null for anything else posted to the window. */
export function readMailFrameMessage(data: unknown): MailFrameMessage | null {
	if (!isRecord(data) || data.kind !== FRAME_MESSAGE) return null;
	if (typeof data.height === "number" && Number.isFinite(data.height)) {
		return {
			height: Math.min(Math.max(0, Math.ceil(data.height)), MAX_FRAME_HEIGHT),
		};
	}
	if (typeof data.open === "string" && OPENABLE.test(data.open)) {
		return { open: data.open };
	}
	return null;
}

function nonce(): string {
	const bytes = crypto.getRandomValues(new Uint8Array(18));
	return btoa(String.fromCharCode(...bytes));
}

let sanitizerWorks: boolean | undefined;

/**
 * DOMPurify hands markup back untouched where it can't walk the DOM (some test DOMs do so while
 * reporting support), so a mail's HTML is shown only where a handler provably gets removed.
 */
export function mailHtmlSupported(): boolean {
	if (sanitizerWorks !== undefined) return sanitizerWorks;
	if (typeof window === "undefined") return false;
	const purify = DOMPurify(window);
	sanitizerWorks =
		purify.isSupported &&
		!purify
			.sanitize('<img src="x" onerror="x()"><script>x()</script>')
			.includes("x()");
	return sanitizerWorks;
}

/** `<logo@x>`, `logo@x` and `LOGO@X` name the same part. */
export function normalizeContentId(id: string): string {
	return id.trim().replace(/^<|>$/g, "").toLowerCase();
}

/**
 * What a CSP must allow to load `url`: its origin, or its scheme where it has none, as for the
 * desktop's `asset://localhost/…` files. `data:` and `blob:` are always allowed.
 */
function sourceOf(url: string): string | undefined {
	try {
		const parsed = new URL(url);
		if (parsed.protocol === "data:" || parsed.protocol === "blob:") return;
		return parsed.origin === "null" ? parsed.protocol : parsed.origin;
	} catch {
		return undefined;
	}
}

function contentSecurityPolicy(
	options: MailHtmlOptions,
	scriptNonce: string,
): string {
	const origins = new Set<string>();
	for (const url of options.inline.values()) {
		const source = sourceOf(url);
		if (source) origins.add(source);
	}
	const images = [
		...(options.remote ? ["*"] : []),
		"data:",
		"blob:",
		...origins,
	].join(" ");
	return `default-src 'none'; script-src 'nonce-${scriptNonce}'; img-src ${images}; media-src ${images}; style-src 'unsafe-inline'; font-src data:`;
}

/** The look a mail's `<body>` asks for, as a style its wrapper can carry: divs ignore `bgcolor`. */
function bodyStyle(body: HTMLElement): string {
	const color = (name: string) => {
		const value = body.getAttribute(name)?.trim();
		return value && COLOR.test(value) ? value : undefined;
	};
	const background = color("bgcolor");
	const text = color("text");
	return [
		MAIL_PADDING,
		background && `background-color:${background}`,
		text && `color:${text}`,
		body.getAttribute("style"),
	]
		.filter(Boolean)
		.join(";");
}

/**
 * The mail's HTML, safe to show in a sandboxed frame: none of its scripts, forms, frames or
 * outside style sheets, links open outside, `cid:` images point at the kept files, and nothing
 * loads from the web until `remote` allows it. The reader's own script comes last.
 */
export function mailHtmlDocument(
	html: string,
	options: MailHtmlOptions,
): MailHtmlDocument | null {
	if (!mailHtmlSupported()) return null;
	const purify = DOMPurify(window);
	let blockedRemote = false;
	const withoutRemote = (css: string) => {
		const imported = css.replace(CSS_IMPORT, "");
		if (options.remote || !CSS_REMOTE.test(imported)) return imported;
		blockedRemote = true;
		return imported.replace(CSS_REMOTE_ALL, "none");
	};
	purify.addHook("uponSanitizeElement", (node, data) => {
		if (data.tagName === "style" && node.textContent) {
			node.textContent = withoutRemote(node.textContent);
		}
	});
	purify.addHook("afterSanitizeAttributes", (node) => {
		const element = node as Element;
		if (element.tagName === "A" && element.hasAttribute("href")) {
			element.setAttribute("target", "_blank");
			element.setAttribute("rel", "noopener noreferrer");
		}
		for (const name of URL_ATTRIBUTES) {
			const value = element.getAttribute(name);
			if (!value) continue;
			const cid = CID_URL.exec(value);
			if (cid?.[1]) {
				const url = options.inline.get(normalizeContentId(cid[1]));
				if (url) element.setAttribute(name, url);
				else element.removeAttribute(name);
			} else if (!options.remote && REMOTE_URL.test(value)) {
				element.removeAttribute(name);
				blockedRemote = true;
			}
		}
		if (!options.remote && element.hasAttribute("srcset")) {
			element.removeAttribute("srcset");
			blockedRemote = true;
		}
		const style = element.getAttribute("style");
		if (style) element.setAttribute("style", withoutRemote(style));
	});
	const source = new window.DOMParser().parseFromString(html, "text/html");
	const wrapper = source.createElement("div");
	wrapper.setAttribute("style", bodyStyle(source.body));
	const bodyClass = source.body.getAttribute("class");
	if (bodyClass) wrapper.setAttribute("class", bodyClass);
	wrapper.append(...source.querySelectorAll("style"));
	wrapper.append(...source.body.childNodes);
	const clean = purify.sanitize(wrapper.outerHTML, {
		FORCE_BODY: true,
		FORBID_TAGS: FORBIDDEN_TAGS,
		ADD_ATTR: ["target"],
		ALLOW_DATA_ATTR: false,
	});
	const scriptNonce = nonce();
	const head = [
		'<meta charset="utf-8">',
		`<meta http-equiv="Content-Security-Policy" content="${contentSecurityPolicy(options, scriptNonce)}">`,
		`<style>${BASE_STYLE}</style>`,
	].join("");
	const script = `<script nonce="${scriptNonce}">${FRAME_SCRIPT}</script>`;
	return {
		html: `<!doctype html><html><head>${head}</head><body>${clean}${script}</body></html>`,
		blockedRemote,
	};
}
