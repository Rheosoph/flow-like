import { isAzureBlobStorageUrl } from "./storage-url";

export interface PreparedArtworkUpload {
	signed_url: string;
	upload_id: string;
}

/** A completion-capable API keeps existing artwork until the uploaded image is valid. */
export function requireArtworkUpload(value: unknown): PreparedArtworkUpload {
	if (
		!value ||
		typeof value !== "object" ||
		!("signed_url" in value) ||
		typeof value.signed_url !== "string" ||
		!value.signed_url ||
		!("upload_id" in value) ||
		typeof value.upload_id !== "string" ||
		!/^[a-zA-Z0-9]{1,128}$/.test(value.upload_id)
	) {
		throw new Error(
			"This server does not support completed artwork uploads. Update the server and try again.",
		);
	}
	return { signed_url: value.signed_url, upload_id: value.upload_id };
}

/**
 * A server without completion ignores `completion=true`: it has already pointed the
 * metadata at the signed object, so the bytes must still be written there.
 */
function legacySignedUrl(value: unknown): string | undefined {
	if (!value || typeof value !== "object" || "upload_id" in value) return;
	if (!("signed_url" in value) || typeof value.signed_url !== "string") return;
	return value.signed_url || undefined;
}

async function putArtwork(signedUrl: string, file: Blob): Promise<void> {
	if (file.size > 20 * 1024 * 1024)
		throw new Error("Artwork must be 20 MiB or smaller.");
	const headers: HeadersInit = {
		"Content-Type": file.type || "application/octet-stream",
	};
	if (isAzureBlobStorageUrl(signedUrl)) headers["x-ms-blob-type"] = "BlockBlob";
	const response = await fetch(signedUrl, {
		method: "PUT",
		body: file,
		headers,
	});
	if (!response.ok)
		throw new Error(
			`Failed to upload artwork (${response.status} ${response.statusText})`,
		);
}

export async function uploadArtwork(
	prepared: unknown,
	file: Blob,
	complete: (uploadId: string) => Promise<unknown>,
): Promise<void> {
	const legacy = legacySignedUrl(prepared);
	if (legacy) return putArtwork(legacy, file);
	const { signed_url, upload_id } = requireArtworkUpload(prepared);
	await putArtwork(signed_url, file);
	await complete(upload_id);
}
