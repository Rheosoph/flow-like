import lock from "../../editors/editors.lock.json";

export const EDITOR_RUNTIME_CHANNEL = "flow-like-editor-runtime";

interface PinnedEditor {
	version: string;
	fingerprint: string;
	label: string;
	extensions?: string[];
	maxBytes?: number;
}

const editors: Record<string, PinnedEditor> = lock.editors;

export function pinnedEditor(id: string): PinnedEditor | undefined {
	return Object.hasOwn(editors, id) ? editors[id] : undefined;
}

export function editorFrameUrl(id: string, session: string): string {
	return `/editors/${id}/index.html?session=${encodeURIComponent(session)}`;
}

export function editorBaseUrl(id: string): string {
	const editor = pinnedEditor(id);
	if (!editor) throw new Error(`No editor build is pinned for ${id}.`);
	return `${lock.cdn}${id}/${editor.fingerprint}/`;
}

export function editorLicensesUrl(id: string): string {
	return `${editorBaseUrl(id)}licenses/index.html`;
}

export type EditorRuntimeErrorCode =
	| "offline"
	| "network"
	| "unavailable"
	| "integrity"
	| "unsupported"
	| "failed";

export type EditorRuntimeState =
	| { phase: "pending" }
	| { phase: "manifest" }
	| { phase: "download"; loaded: number; total: number; cached: number }
	| { phase: "start" }
	| { phase: "ready" }
	| { phase: "failed"; code: EditorRuntimeErrorCode; error: string };

export type EditorRuntimeMessage = Exclude<
	EditorRuntimeState,
	{ phase: "pending" } | { phase: "ready" }
>;

const ERROR_CODES = new Set<string>([
	"offline",
	"network",
	"unavailable",
	"integrity",
	"unsupported",
	"failed",
]);

function isByteCount(value: unknown): value is number {
	return Number.isSafeInteger(value) && (value as number) >= 0;
}

export function readEditorRuntimeMessage(
	event: MessageEvent,
	frame: Window | null,
	origin: string,
	session: string,
): EditorRuntimeMessage | null {
	if (!frame || event.source !== frame || event.origin !== origin) return null;
	const data = event.data;
	if (
		!data ||
		typeof data !== "object" ||
		data.channel !== EDITOR_RUNTIME_CHANNEL ||
		data.session !== session
	)
		return null;
	if (data.type === "runtime-error")
		return typeof data.error === "string" && ERROR_CODES.has(data.code)
			? { phase: "failed", code: data.code, error: data.error.slice(0, 500) }
			: null;
	if (data.type !== "runtime-progress") return null;
	switch (data.phase) {
		case "manifest":
		case "start":
			return { phase: data.phase };
		case "download":
			return isByteCount(data.loaded) &&
				isByteCount(data.total) &&
				isByteCount(data.cached) &&
				data.loaded <= data.total &&
				data.cached <= data.total
				? {
						phase: "download",
						loaded: data.loaded,
						total: data.total,
						cached: data.cached,
					}
				: null;
		default:
			return null;
	}
}
