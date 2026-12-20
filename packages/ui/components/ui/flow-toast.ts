import { toast } from "sonner";
import {
	type ParsedToastMessage,
	needsRichToast,
	parseToastMessage,
} from "../../lib/toast-message";

export type FlowToastLevel = "success" | "info" | "warning" | "error";

const FILE_TOAST_MS = 20_000;
const MIN_LONG_TOAST_MS = 8_000;
const MAX_LONG_TOAST_MS = 20_000;
const READING_MS_PER_CHAR = 50;

function toastFor(level: FlowToastLevel | undefined) {
	switch (level) {
		case "success":
			return toast.success;
		case "error":
			return toast.error;
		case "warning":
			return toast.warning;
		case "info":
			return toast.info;
		default:
			return toast;
	}
}

function richToastDuration(parsed: ParsedToastMessage): number {
	if (parsed.files.length > 0) return FILE_TOAST_MS;
	return Math.min(
		MAX_LONG_TOAST_MS,
		Math.max(MIN_LONG_TOAST_MS, parsed.visibleLength * READING_MS_PER_CHAR),
	);
}

/**
 * Shows a message a flow sent: linked files as file cards with download, other links shortened,
 * and long text clamped with "Show more". Plain short text stays an ordinary toast.
 */
export function showFlowToast(message: string, level?: FlowToastLevel): void {
	if (!message.trim()) return;
	const show = toastFor(level);
	const parsed = parseToastMessage(message);
	if (!needsRichToast(parsed)) {
		show(message);
		return;
	}
	void import("./flow-toast-content").then(
		({ richToastParts }) => {
			const { title, description } = richToastParts(parsed, message);
			show(title, { description, duration: richToastDuration(parsed) });
		},
		(error) => {
			console.warn("Loading the rich toast view failed:", error);
			show(message);
		},
	);
}

function toastLevelOf(value: unknown): FlowToastLevel | undefined {
	return value === "success" ||
		value === "info" ||
		value === "warning" ||
		value === "error"
		? value
		: undefined;
}

/** Shows the payload of a run's `toast` event. */
export function showFlowToastEvent(payload: unknown): void {
	if (!payload || typeof payload !== "object") return;
	const { message, level, variant, type } = payload as Record<string, unknown>;
	if (typeof message !== "string") return;
	showFlowToast(message, toastLevelOf(level ?? variant ?? type));
}
