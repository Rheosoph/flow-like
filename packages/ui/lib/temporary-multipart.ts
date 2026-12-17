/**
 * Large temporary uploads go to storage in parts (`POST /tmp/multipart`).
 *
 * One signed PUT carries a whole file at most to the first network hiccup, and
 * a WebView may hold the whole body in memory while it sends. Parts keep each
 * request small and retryable on its own. The API signs parts on demand, because
 * a signed URL dies with the credential behind it and a 5 GiB upload outlives
 * any batch signed up front, and completes the upload from the store's own
 * record of the parts. The parts run through {@link runBulkUpload}, so they get
 * the same concurrency, retries and progress as files do.
 */

import {
	BulkUploadAbortError,
	type IBulkUploadTask,
	abortableDelay,
	runBulkUpload,
} from "./bulk-upload";
import { uploadToSignedUrl } from "./signed-upload";
import type { ITemporaryPresignedUpload } from "./temporary-upload-batch";

/** Files from this size on go up in parts. */
export const TEMPORARY_MULTIPART_THRESHOLD_BYTES = 32 * 1024 * 1024;
const PART_CONCURRENCY = 4;
const PART_SIGN_BATCH = 20;
const COMPLETE_ATTEMPTS = 3;
const COMPLETE_RETRY_DELAY_MS = 1_000;

export interface ITemporaryMultipartSession {
	uploadId: string;
	partSize: number;
	partCount: number;
}

/** `POST /tmp/multipart`: without `multipart`, PUT the whole file to `uploadUrl`. */
export interface ITemporaryMultipartStart extends ITemporaryPresignedUpload {
	multipart?: ITemporaryMultipartSession;
}

export interface ITemporaryMultipartPart {
	partNumber: number;
	url: string;
}

export interface ITemporaryMultipartApi {
	start(file: File): Promise<ITemporaryMultipartStart>;
	signParts(
		key: string,
		uploadId: string,
		size: number,
		partNumbers: number[],
	): Promise<ITemporaryMultipartPart[]>;
	complete(key: string, uploadId: string, file: File): Promise<void>;
	abort(key: string, uploadId: string): Promise<void>;
}

/** An authenticated JSON POST against the API, relative to its base. */
export type TemporaryApiPost = <T>(path: string, body: unknown) => Promise<T>;

/** A part failed after its own retries; retrying the whole file would repeat them. */
export class TemporaryMultipartError extends Error {
	constructor(message: string) {
		super(message);
		this.name = "TemporaryMultipartError";
	}
}

export function createTemporaryMultipartApi(
	post: TemporaryApiPost,
	appId?: string,
): ITemporaryMultipartApi {
	return {
		start: (file) =>
			post<ITemporaryMultipartStart>("tmp/multipart", {
				appId,
				contentType: file.type || undefined,
				filename: file.name,
				size: file.size,
			}),
		signParts: async (key, uploadId, size, partNumbers) => {
			const response = await post<{ parts?: ITemporaryMultipartPart[] }>(
				"tmp/multipart/parts",
				{ key, uploadId, size, partNumbers },
			);
			return response?.parts ?? [];
		},
		complete: async (key, uploadId, file) => {
			await post("tmp/multipart/complete", {
				key,
				uploadId,
				size: file.size,
				contentType: file.type || undefined,
				filename: file.name,
			});
		},
		abort: async (key, uploadId) => {
			await post("tmp/multipart/abort", { key, uploadId });
		},
	};
}

/** Whether a start response asks for a part-wise upload. */
export function isMultipartStart(
	start: ITemporaryMultipartStart,
): start is ITemporaryMultipartStart & {
	key: string;
	multipart: ITemporaryMultipartSession;
} {
	return Boolean(start.multipart && start.key);
}

function partTasks(
	file: File,
	session: ITemporaryMultipartSession,
): IBulkUploadTask[] {
	return Array.from({ length: session.partCount }, (_, index) => {
		const start = index * session.partSize;
		const end = Math.min(file.size, start + session.partSize);
		return {
			path: String(index + 1),
			file: new File([file.slice(start, end)], file.name),
		};
	});
}

function errorMessage(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

async function completeUpload(
	api: ITemporaryMultipartApi,
	key: string,
	uploadId: string,
	file: File,
	signal: AbortSignal,
): Promise<void> {
	for (let attempt = 1; ; attempt += 1) {
		try {
			await api.complete(key, uploadId, file);
			return;
		} catch (error) {
			if (signal.aborted) throw new BulkUploadAbortError();
			if (attempt >= COMPLETE_ATTEMPTS)
				throw new TemporaryMultipartError(
					`Completing the upload of ${file.name} failed: ${errorMessage(error)}`,
				);
			await abortableDelay(COMPLETE_RETRY_DELAY_MS * attempt, signal);
		}
	}
}

/**
 * Uploads `file` in the parts `start` describes and completes it. Any failure
 * aborts the upload on the server so its parts do not linger.
 */
export async function sendTemporaryMultipart(
	api: ITemporaryMultipartApi,
	start: ITemporaryMultipartStart & {
		key: string;
		multipart: ITemporaryMultipartSession;
	},
	file: File,
	onBytes: (loaded: number) => void,
	signal: AbortSignal,
): Promise<void> {
	const { key, multipart: session } = start;
	const stopParts = new AbortController();
	const forwardAbort = () => stopParts.abort();
	if (signal.aborted) stopParts.abort();
	else signal.addEventListener("abort", forwardAbort, { once: true });

	try {
		const outcome = await runBulkUpload<string>(
			partTasks(file, session),
			{
				prepare: async (paths) => {
					const signed = await api.signParts(
						key,
						session.uploadId,
						file.size,
						paths.map(Number),
					);
					return new Map(
						signed.map((part) => [String(part.partNumber), part.url]),
					);
				},
				send: (url, task, onPartBytes, partSignal) =>
					uploadToSignedUrl(url, task.file, {
						onBytes: onPartBytes,
						signal: partSignal,
						headers: {},
					}),
			},
			{
				signal: stopParts.signal,
				concurrency: PART_CONCURRENCY,
				batchSize: PART_SIGN_BATCH,
				onProgress: (_percent, detail) => {
					if (!detail) return;
					onBytes(detail.uploadedBytes);
					// One lost part loses the file; stop sending the others.
					if (detail.failedFiles > 0) stopParts.abort();
				},
			},
		);

		if (signal.aborted) throw new BulkUploadAbortError();
		const [failure] = outcome.failed;
		if (failure)
			throw new TemporaryMultipartError(
				`Part ${failure.path} of ${session.partCount} of ${file.name} failed: ${failure.error}`,
			);
		if (outcome.cancelled) throw new BulkUploadAbortError();

		await completeUpload(api, key, session.uploadId, file, signal);
	} catch (error) {
		void api.abort(key, session.uploadId).catch(() => undefined);
		throw error;
	} finally {
		signal.removeEventListener("abort", forwardAbort);
	}
}
