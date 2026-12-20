export type WidgetRequestErrorCode =
	| "not-granted"
	| "unsupported"
	| "denied"
	| "needs-tap"
	| "paused"
	| "busy"
	| "cancelled"
	| "unavailable"
	| "timeout"
	| "invalid"
	| "failed"
	| "connection-replaced"
	| "disposed";

const ERROR_CODES: ReadonlySet<string> = new Set<WidgetRequestErrorCode>([
	"not-granted",
	"unsupported",
	"denied",
	"needs-tap",
	"paused",
	"busy",
	"cancelled",
	"unavailable",
	"timeout",
	"invalid",
	"failed",
	"connection-replaced",
	"disposed",
]);

/** A failed host request; `code` says why. */
export class WidgetRequestError extends Error {
	constructor(
		readonly code: WidgetRequestErrorCode,
		message: string,
	) {
		super(message);
		this.name = "WidgetRequestError";
	}
}

/** The host's reason, as it travels in a result payload. */
export interface WidgetRequestFailure {
	code: WidgetRequestErrorCode;
	message: string;
}

/** The host's failure, or `failed` when it sent none the widget can read. */
export function hostFailure(
	value: unknown,
	fallback: string,
): WidgetRequestError {
	const failure = value as Partial<WidgetRequestFailure> | null | undefined;
	return typeof failure?.code === "string" && ERROR_CODES.has(failure.code)
		? new WidgetRequestError(
				failure.code as WidgetRequestErrorCode,
				typeof failure.message === "string" ? failure.message : fallback,
			)
		: new WidgetRequestError("failed", fallback);
}

const aborted = () => new DOMException("Request aborted", "AbortError");

/** Correlates host requests by id with a timeout, an abort signal and a cap on requests in flight. */
export function createPendingRequests<T>(options: {
	prefix: string;
	timeoutMs: number;
	maxInFlight: number;
	cancel: (requestId: string) => void;
}) {
	let sequence = 0;
	const pending = new Map<
		string,
		{
			resolve: (value: T) => void;
			reject: (reason: Error) => void;
			cleanup: () => void;
		}
	>();

	function settle(requestId: string, outcome: { value: T } | { error: Error }) {
		const entry = pending.get(requestId);
		if (!entry) return;
		pending.delete(requestId);
		entry.cleanup();
		if ("error" in outcome) entry.reject(outcome.error);
		else entry.resolve(outcome.value);
	}

	return {
		start(send: (requestId: string) => void, signal?: AbortSignal): Promise<T> {
			if (signal?.aborted) return Promise.reject(aborted());
			if (pending.size >= options.maxInFlight)
				return Promise.reject(
					new WidgetRequestError("busy", "Another request is still running"),
				);
			const requestId = `${options.prefix}-${++sequence}`;
			return new Promise<T>((resolve, reject) => {
				const abort = () => {
					options.cancel(requestId);
					settle(requestId, { error: aborted() });
				};
				const timer = setTimeout(() => {
					options.cancel(requestId);
					settle(requestId, {
						error: new WidgetRequestError("timeout", "The host did not answer"),
					});
				}, options.timeoutMs);
				pending.set(requestId, {
					resolve,
					reject,
					cleanup: () => {
						clearTimeout(timer);
						signal?.removeEventListener("abort", abort);
					},
				});
				signal?.addEventListener("abort", abort, { once: true });
				send(requestId);
			});
		},
		resolve(requestId: string, value: T) {
			settle(requestId, { value });
		},
		reject(requestId: string, error: Error) {
			settle(requestId, { error });
		},
		/** Rejects every open request; `cancelHost` also tells the host to stop them. */
		rejectAll(error: () => Error, cancelHost = false) {
			for (const requestId of [...pending.keys()]) {
				if (cancelHost) options.cancel(requestId);
				settle(requestId, { error: error() });
			}
		},
	};
}

export const connectionReplaced = () =>
	new WidgetRequestError("connection-replaced", "Widget connection replaced");
export const widgetDisposed = () =>
	new WidgetRequestError("disposed", "Widget is disposed");
