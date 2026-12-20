"use client";

import { useQuery } from "@tanstack/react-query";
import { useBackend } from "../../../state/backend-state";
import type { IBotMailFile } from "../../../state/backend-state/bot-state";

/** Signed URLs live about a minute on some stores, so a mail re-signs when it opens again. */
const SIGNED_URL_FRESH_MS = 30_000;

function fileKey(file: IBotMailFile): string {
	return `${file.app_id}/${file.path}`;
}

/** Signed URLs of the mail's files in the bot's workspace, by `app_id/path`. */
export function useMailFileUrls(files: readonly IBotMailFile[]) {
	const storage = useBackend().storageState;
	const keys = files.map(fileKey);
	return useQuery({
		queryKey: ["bots", "mail", "file-urls", ...keys],
		queryFn: async () => {
			const byApp = new Map<string, string[]>();
			for (const file of files) {
				byApp.set(file.app_id, [...(byApp.get(file.app_id) ?? []), file.path]);
			}
			const urls = new Map<string, string>();
			for (const [appId, paths] of byApp) {
				const results = await storage.downloadStorageItems(appId, paths);
				for (const result of results ?? []) {
					if (result.url) urls.set(`${appId}/${result.prefix}`, result.url);
				}
			}
			return urls;
		},
		enabled: files.length > 0,
		staleTime: SIGNED_URL_FRESH_MS,
	});
}

export function mailFileUrl(
	urls: ReadonlyMap<string, string> | undefined,
	file: IBotMailFile,
): string | undefined {
	return urls?.get(fileKey(file));
}

/** A text file the mail left (its HTML or its whole plain text); the hash keeps it cached. */
export function useMailFileText(
	file: IBotMailFile | undefined,
	enabled = true,
) {
	const storage = useBackend().storageState;
	return useQuery({
		queryKey: [
			"bots",
			"mail",
			"file-text",
			file?.app_id,
			file?.path,
			file?.sha256,
		],
		queryFn: async () => {
			if (!file) throw new Error("No mail file to read");
			const [signed] = await storage.downloadStorageItems(file.app_id, [
				file.path,
			]);
			if (!signed?.url) {
				throw new Error(signed?.error ?? `Couldn't open ${file.path}`);
			}
			const response = await fetch(signed.url);
			if (!response.ok) {
				throw new Error(`Reading ${file.path} failed: ${response.status}`);
			}
			return response.text();
		},
		enabled: Boolean(file) && enabled,
		staleTime: Number.POSITIVE_INFINITY,
	});
}
