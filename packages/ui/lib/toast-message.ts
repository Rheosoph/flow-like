import {
	getDisplayFileName,
	getFileExtension,
} from "../components/interfaces/chat-default/attachment";

export interface ToastFileLink {
	url: string;
	fileName: string;
}

export type ToastSegment =
	| { kind: "text"; text: string }
	| { kind: "link"; url: string; label: string };

export interface ParsedToastMessage {
	segments: ToastSegment[];
	files: ToastFileLink[];
	/** Characters the reader sees once links are shortened and files moved out. */
	visibleLength: number;
	lineCount: number;
}

const LINK_PATTERN =
	/\[([^\]\n]{1,200})\]\(((?:https?|asset):\/\/[^\s)]+)\)|((?:https?|asset):\/\/[^\s<>"'`]+)/gi;
const TRAILING_PUNCTUATION = /[.,;:!?'"»]+$/;
const PAGE_EXTENSIONS = new Set([
	"html",
	"htm",
	"xhtml",
	"php",
	"asp",
	"aspx",
	"jsp",
	"cgi",
]);
const SHORT_PATH_CHARS = 24;
const LONG_TEXT_CHARS = 180;
const LONG_TEXT_LINES = 4;

/** Drops sentence punctuation glued to a bare link, and a `)` the link never opened. */
function trimBareLink(raw: string): string {
	let url = raw.replace(TRAILING_PUNCTUATION, "");
	while (url.endsWith(")") && !url.includes("(")) {
		url = url.slice(0, -1).replace(TRAILING_PUNCTUATION, "");
	}
	return url;
}

function hasParam(params: URLSearchParams, ...names: string[]) {
	return names.some((name) => params.has(name));
}

/** S3, GCS, Azure SAS and CloudFront signed links point at one object, with or without an extension. */
function isSignedObjectUrl(url: URL): boolean {
	const params = new URLSearchParams();
	for (const [key, value] of url.searchParams)
		params.set(key.toLowerCase(), value);
	return (
		hasParam(params, "x-amz-signature", "x-goog-signature") ||
		(params.has("sig") && hasParam(params, "sv", "se")) ||
		(params.has("signature") && hasParam(params, "key-pair-id", "expires"))
	);
}

function dispositionFileName(url: URL): string | undefined {
	const disposition =
		url.searchParams.get("response-content-disposition") ??
		url.searchParams.get("rscd");
	if (!disposition) return undefined;
	const encoded = /filename\*\s*=\s*[^']*''([^;]+)/i.exec(disposition)?.[1];
	if (encoded) return getDisplayFileName(encoded.trim());
	const plain = /filename\s*=\s*"?([^";]+)"?/i.exec(disposition)?.[1];
	return plain ? getDisplayFileName(plain.trim()) : undefined;
}

function pathFileName(url: URL): string {
	const segment = url.pathname.split("/").filter(Boolean).pop() ?? "";
	return segment ? getDisplayFileName(segment) : "";
}

/** The file a link downloads, or null when it reads as a page. */
export function fileLinkOf(raw: string): ToastFileLink | null {
	let url: URL;
	try {
		url = new URL(raw);
	} catch {
		return null;
	}
	const fromPath = pathFileName(url);
	const ext = getFileExtension(fromPath);
	const namesFile = /[a-z]/.test(ext) && !PAGE_EXTENSIONS.has(ext);
	if (!namesFile && !isSignedObjectUrl(url)) return null;
	return {
		url: raw,
		fileName: dispositionFileName(url) ?? (fromPath || url.hostname),
	};
}

/** `host/…/last-segment`, short enough to read in a toast. */
export function shortLinkLabel(raw: string): string {
	try {
		const url = new URL(raw);
		const host = url.hostname.replace(/^www\./, "");
		const path = url.pathname.replace(/\/$/, "");
		if (path.length <= SHORT_PATH_CHARS) return `${host}${path}`;
		const last = getDisplayFileName(path.split("/").pop() ?? "");
		return `${host}/…/${last.length > SHORT_PATH_CHARS ? `${last.slice(0, SHORT_PATH_CHARS)}…` : last}`;
	} catch {
		return raw.length > 48 ? `${raw.slice(0, 48)}…` : raw;
	}
}

function pushText(segments: ToastSegment[], text: string) {
	if (!text) return;
	const last = segments[segments.length - 1];
	if (last?.kind === "text") last.text += text;
	else segments.push({ kind: "text", text });
}

/** Splits a toast message into readable text, short links, and the files its links point at. */
export function parseToastMessage(message: string): ParsedToastMessage {
	const segments: ToastSegment[] = [];
	const files: ToastFileLink[] = [];
	let cursor = 0;

	for (const match of message.matchAll(LINK_PATTERN)) {
		const [whole, label, labelledUrl, bareUrl] = match;
		const start = match.index ?? 0;
		const url = labelledUrl ?? trimBareLink(bareUrl ?? "");
		pushText(segments, message.slice(cursor, start));
		cursor = start + (labelledUrl ? whole.length : url.length);

		const file = fileLinkOf(url);
		if (file) {
			cursor += /^[.,;!?]+/.exec(message.slice(cursor))?.[0].length ?? 0;
			const named = label?.trim();
			files.push(
				named && getFileExtension(named) ? { url, fileName: named } : file,
			);
		} else {
			segments.push({ kind: "link", url, label: label ?? shortLinkLabel(url) });
		}
	}
	pushText(segments, message.slice(cursor));

	for (const segment of segments) {
		if (segment.kind === "text")
			segment.text = segment.text.replace(/[ \t]{2,}/g, " ");
	}
	const first = segments[0];
	if (first?.kind === "text") first.text = first.text.trimStart();
	const last = segments[segments.length - 1];
	if (last?.kind === "text") last.text = last.text.trimEnd();
	const visible = segments.filter(
		(segment) => segment.kind === "link" || segment.text.length > 0,
	);

	const visibleText = visible
		.map((segment) => (segment.kind === "text" ? segment.text : segment.label))
		.join("");
	return {
		segments: visible,
		files,
		visibleLength: visibleText.length,
		lineCount: visibleText ? visibleText.split("\n").length : 0,
	};
}

export function isLongToastText(parsed: ParsedToastMessage): boolean {
	return (
		parsed.visibleLength > LONG_TEXT_CHARS || parsed.lineCount > LONG_TEXT_LINES
	);
}

/** Plain text with no link stays an ordinary toast. */
export function needsRichToast(parsed: ParsedToastMessage): boolean {
	return (
		parsed.files.length > 0 ||
		parsed.segments.some((segment) => segment.kind === "link") ||
		isLongToastText(parsed)
	);
}
