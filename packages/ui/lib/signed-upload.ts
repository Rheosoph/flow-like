/**
 * Single-file transfer to a presigned storage URL.
 *
 * `fetch` cannot report upload progress, so this stays on `XMLHttpRequest`.
 * Every caller previously carried its own copy of this — the web storage
 * backend, the desktop provider — and they disagreed on abort handling and on
 * which failures were distinguishable, which is what made retries impossible to
 * add in one place.
 */

import { BulkUploadAbortError, BulkUploadHttpError } from "./bulk-upload";
import { isAzureBlobStorageUrl } from "./storage-url";

export interface ISignedUploadOptions {
	/** Cumulative bytes sent for this file. */
	onBytes?: (loaded: number, total: number) => void;
	signal?: AbortSignal;
	contentType?: string;
	/** Preserves the original filename on the stored object. */
	contentDisposition?: string;
	/** S3 POST policy fields, including its exact destination and byte bound. */
	fields?: Readonly<Record<string, string>>;
	/**
	 * Headers the URL was signed with, sent verbatim. Replaces the derived
	 * content type, disposition and Azure blob headers, which would otherwise
	 * duplicate or contradict the signed ones.
	 */
	headers?: Readonly<Record<string, string>>;
}

export function uploadToSignedUrl(
	signedUrl: string,
	file: Blob,
	options: ISignedUploadOptions = {},
): Promise<void> {
	const { onBytes, signal, contentType, contentDisposition, fields, headers } =
		options;

	return new Promise<void>((resolve, reject) => {
		if (signal?.aborted) {
			reject(new BulkUploadAbortError());
			return;
		}

		const xhr = new XMLHttpRequest();
		let settled = false;

		const cleanup = () => {
			signal?.removeEventListener("abort", onAbort);
		};
		const finish = (fn: () => void) => {
			if (settled) return;
			settled = true;
			cleanup();
			fn();
		};
		const onAbort = () => {
			// `xhr.abort()` fires the abort listener below, so reject there and
			// keep a single rejection path.
			xhr.abort();
		};

		xhr.upload.addEventListener("progress", (event) => {
			if (event.lengthComputable) {
				const loaded =
					fields && event.total > 0
						? Math.min(
								file.size,
								Math.round((file.size * event.loaded) / event.total),
							)
						: event.loaded;
				onBytes?.(loaded, file.size);
			}
		});

		xhr.addEventListener("load", () => {
			if (xhr.status >= 200 && xhr.status < 300) {
				onBytes?.(file.size, file.size);
				finish(resolve);
				return;
			}
			finish(() =>
				reject(
					new BulkUploadHttpError(
						xhr.status,
						`Upload failed with status ${xhr.status}: ${xhr.statusText || "no status text"}`,
					),
				),
			);
		});

		// Status 0 is the browser refusing to expose the real one — network
		// down, DNS, TLS, or a missing CORS header on the bucket. It is
		// retryable, and a run that fails every file this way is the signature
		// of a bucket without CORS configured for this origin.
		xhr.addEventListener("error", () =>
			finish(() =>
				reject(
					new BulkUploadHttpError(
						0,
						"Upload failed: network error (check storage CORS configuration)",
					),
				),
			),
		);
		xhr.addEventListener("timeout", () =>
			finish(() => reject(new BulkUploadHttpError(408, "Upload timed out"))),
		);
		xhr.addEventListener("abort", () =>
			finish(() => reject(new BulkUploadAbortError())),
		);

		xhr.open(fields ? "POST" : "PUT", signedUrl);
		if (fields) {
			// Some S3-compatible stores authenticate STS before reading multipart fields.
			// Keep the policy-bound token in the form and send the same value as a header.
			const sessionToken = fields["x-amz-security-token"];
			if (sessionToken)
				xhr.setRequestHeader("x-amz-security-token", sessionToken);
			const form = new FormData();
			for (const [name, value] of Object.entries(fields))
				form.append(name, value);
			// S3 requires the file field last. The browser supplies the multipart boundary.
			form.append("file", file);
			signal?.addEventListener("abort", onAbort, { once: true });
			xhr.send(form);
			return;
		}
		if (headers) {
			for (const [name, value] of Object.entries(headers))
				xhr.setRequestHeader(name, value);
		} else {
			setDerivedHeaders(xhr, signedUrl, file, contentType, contentDisposition);
		}

		signal?.addEventListener("abort", onAbort, { once: true });
		xhr.send(file);
	});
}

function setDerivedHeaders(
	xhr: XMLHttpRequest,
	signedUrl: string,
	file: Blob,
	contentType?: string,
	contentDisposition?: string,
) {
	xhr.setRequestHeader(
		"Content-Type",
		contentType || file.type || "application/octet-stream",
	);
	const azure = isAzureBlobStorageUrl(signedUrl);
	if (contentDisposition) {
		xhr.setRequestHeader(
			azure ? "x-ms-blob-content-disposition" : "Content-Disposition",
			contentDisposition,
		);
	}
	if (azure) xhr.setRequestHeader("x-ms-blob-type", "BlockBlob");
}
