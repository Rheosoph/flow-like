import {
	BulkUploadAbortError,
	type BulkUploadProgressCallback,
	type IBulkUploadResult,
	type IStorageItem,
	type IStorageListOptions,
	type IStorageState,
	type IStorageUploadOptions,
	assertBulkUploadSucceeded,
	requestPrefixesInBatches,
	runBulkUpload,
	storageDisplayName,
	toUploadTasks,
	uploadToSignedUrl,
} from "@flow-like/flow-like-ui";
import { asArray } from "@flow-like/flow-like-ui/lib/response-shape";
import type { IStorageItemActionResult } from "@flow-like/flow-like-ui/state/backend-state/types";
import { invoke } from "@tauri-apps/api/core";
import { dirname, resolve } from "@tauri-apps/api/path";
import { save } from "@tauri-apps/plugin-dialog";
import { mkdir, open, remove, rename } from "@tauri-apps/plugin-fs";
import { fetcher } from "../../lib/api";
import type { TauriBackend } from "../tauri-provider";

type StorageScope = "app" | "user";

/**
 * Local writes go through Tauri IPC to the filesystem, so they do not benefit
 * from the connection parallelism a remote upload does. Kept low deliberately.
 */
const LOCAL_WRITE_CONCURRENCY = 4;

/** Files at or above this size stream instead of being buffered whole. */
const LOCAL_STREAM_THRESHOLD_BYTES = 8 * 1024 * 1024;

function isLocalAssetUrl(url: string): boolean {
	return (
		url.startsWith("asset://") || url.startsWith("http://asset.localhost/")
	);
}

/**
 * Write beside the destination, then replace it after closing the complete file.
 * A failed or cancelled upload leaves the previous contents intact.
 */
async function writeLocalFile(
	url: string,
	file: File,
	onBytes: (loaded: number) => void,
	signal: AbortSignal,
): Promise<void> {
	const checkCancelled = () => {
		if (signal.aborted) throw new BulkUploadAbortError();
	};
	checkCancelled();
	const rawPath = decodeURIComponent(
		url
			.replace("http://asset.localhost/", "")
			.replaceAll("asset://localhost/", ""),
	);

	const parentDir = await dirname(rawPath);
	await mkdir(parentDir, { recursive: true });

	const resolvedPath = await resolve(rawPath);
	const temporaryPath = await resolve(
		parentDir,
		`flow-like-upload-${crypto.randomUUID()}.tmp`,
	);
	checkCancelled();
	const fileHandle = await open(temporaryPath, {
		createNew: true,
		write: true,
	});
	if (!fileHandle) {
		throw new Error(`Could not open ${rawPath} for writing`);
	}
	const writeAll = async (bytes: Uint8Array) => {
		let offset = 0;
		while (offset < bytes.length) {
			checkCancelled();
			const written = await fileHandle.write(bytes.subarray(offset));
			if (
				!Number.isSafeInteger(written) ||
				written <= 0 ||
				written > bytes.length - offset
			) {
				throw new Error(`Could not write the complete file: ${rawPath}`);
			}
			offset += written;
		}
	};

	let closed = false;
	let committed = false;
	try {
		if (file.size < LOCAL_STREAM_THRESHOLD_BYTES) {
			const bytes = new Uint8Array(await file.arrayBuffer());
			checkCancelled();
			await writeAll(bytes);
			onBytes(file.size);
		} else {
			const reader = file.stream().getReader();
			let bytesWritten = 0;
			try {
				for (;;) {
					checkCancelled();
					const { done, value } = await reader.read();
					if (done) break;
					checkCancelled();
					await writeAll(value);
					bytesWritten += value.length;
					onBytes(bytesWritten);
				}
			} finally {
				reader.releaseLock();
			}
		}
		await fileHandle.close();
		closed = true;
		checkCancelled();
		// A sibling stays on the same filesystem, where rename replaces the old
		// file without first removing it. Failed replacement keeps the old file.
		await rename(temporaryPath, resolvedPath);
		committed = true;
	} finally {
		if (!closed) await fileHandle.close().catch(() => {});
		if (!committed) await remove(temporaryPath).catch(() => {});
	}
}

export class StorageState implements IStorageState {
	constructor(private readonly backend: TauriBackend) {}
	async readStorageItem(
		appId: string,
		prefix: string,
		userScoped: boolean,
	): Promise<ArrayBuffer | null> {
		if (!(await this.backend.storesFilesLocally(appId))) return null;
		return invoke<ArrayBuffer>("storage_resource_read", {
			appId,
			prefix,
			userScoped,
		});
	}

	async listStorageItems(
		appId: string,
		prefix: string,
		options?: IStorageListOptions,
	): Promise<IStorageItem[]> {
		const local = await this.backend.storesFilesLocally(appId);

		if (local) {
			const items = await invoke<IStorageItem[]>("storage_list", {
				appId: appId,
				prefix: prefix,
			});
			return items;
		}

		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.backend.queryClient
		) {
			throw new Error(
				"Backend is not properly initialized for listing storage items.",
			);
		}

		const items = await fetcher<IStorageItem[]>(
			this.backend.profile,
			`apps/${appId}/data/list${options?.refresh ? "?refresh=true" : ""}`,
			{
				method: "POST",
				body: JSON.stringify({
					prefix: prefix,
				}),
			},
			this.backend.auth,
		);

		return asArray(items);
	}
	async listStorageItemsUser(
		appId: string,
		prefix: string,
		options?: IStorageListOptions,
	): Promise<IStorageItem[]> {
		const local = await this.backend.storesFilesLocally(appId);

		if (local) {
			const items = await invoke<IStorageItem[]>("storage_user_list", {
				appId: appId,
				prefix: prefix,
			});
			return items;
		}

		if (
			!this.backend.profile ||
			!this.backend.auth ||
			!this.backend.queryClient
		) {
			throw new Error(
				"Backend is not properly initialized for listing storage items.",
			);
		}

		const items = await fetcher<IStorageItem[]>(
			this.backend.profile,
			`apps/${appId}/data/user/list${options?.refresh ? "?refresh=true" : ""}`,
			{
				method: "POST",
				body: JSON.stringify({
					prefix: prefix,
				}),
			},
			this.backend.auth,
		);

		return asArray(items);
	}
	async renameStorageItem(
		appId: string,
		prefix: string,
		newName: string,
		isDir: boolean,
	): Promise<void> {
		await this.renameInternal(appId, prefix, newName, isDir, "app");
	}
	async renameStorageItemUser(
		appId: string,
		prefix: string,
		newName: string,
		isDir: boolean,
	): Promise<void> {
		await this.renameInternal(appId, prefix, newName, isDir, "user");
	}
	private async renameInternal(
		appId: string,
		prefix: string,
		newName: string,
		isDir: boolean,
		scope: StorageScope,
	): Promise<void> {
		if (await this.backend.storesFilesLocally(appId)) {
			await invoke(
				scope === "user" ? "storage_user_rename" : "storage_rename",
				{
					appId,
					prefix,
					newName,
					isDir,
				},
			);
			return;
		}

		const { profile, auth, queryClient } = this.backend;
		if (!profile || !auth || !queryClient) {
			throw new Error("Backend is not properly initialized for renaming.");
		}
		const endpoint =
			scope === "user"
				? `apps/${appId}/data/user/rename`
				: `apps/${appId}/data/rename`;
		await fetcher<void>(
			profile,
			endpoint,
			{
				method: "POST",
				body: JSON.stringify({ prefix, new_name: newName, is_dir: isDir }),
			},
			auth,
		);
	}
	async deleteStorageItems(appId: string, prefixes: string[]): Promise<void> {
		const local = await this.backend.storesFilesLocally(appId);

		if (!local) {
			if (
				!this.backend.profile ||
				!this.backend.auth ||
				!this.backend.queryClient
			) {
				throw new Error("Backend is not properly initialized for deletion.");
			}

			await fetcher<void>(
				this.backend.profile,
				`apps/${appId}/data`,
				{
					method: "DELETE",
					body: JSON.stringify({
						prefixes: prefixes,
					}),
				},
				this.backend.auth,
			);
		}

		await invoke("storage_remove", {
			appId: appId,
			prefixes: prefixes,
		});
	}
	async deleteStorageItemsUser(
		appId: string,
		prefixes: string[],
	): Promise<void> {
		const local = await this.backend.storesFilesLocally(appId);

		if (!local) {
			if (
				!this.backend.profile ||
				!this.backend.auth ||
				!this.backend.queryClient
			) {
				throw new Error("Backend is not properly initialized for deletion.");
			}

			await fetcher<void>(
				this.backend.profile,
				`apps/${appId}/data/user`,
				{
					method: "DELETE",
					body: JSON.stringify({
						prefixes: prefixes,
					}),
				},
				this.backend.auth,
			);
		}

		await invoke("storage_user_remove", {
			appId: appId,
			prefixes: prefixes,
		});
	}
	async downloadStorageItems(
		appId: string,
		prefixes: string[],
	): Promise<IStorageItemActionResult[]> {
		const local = await this.backend.storesFilesLocally(appId);

		if (!local) {
			if (
				!this.backend.profile ||
				!this.backend.auth ||
				!this.backend.queryClient
			) {
				throw new Error("Backend is not properly initialized for deletion.");
			}

			const profile = this.backend.profile;
			const auth = this.backend.auth;
			// The route caps a request at MAX_PREFIXES and rejects anything
			// larger, so a large selection goes over in batches.
			// Keep the returned URLs because storage files can be overwritten.
			return requestPrefixesInBatches(
				prefixes,
				async (batch) =>
					fetcher<IStorageItemActionResult[]>(
						profile,
						`apps/${appId}/data/download`,
						{
							method: "POST",
							body: JSON.stringify({ prefixes: batch }),
						},
						auth,
					),
				{ errorMessage: "Download failed" },
			);
		}

		const items = await invoke<IStorageItemActionResult[]>("storage_get", {
			appId: appId,
			prefixes: prefixes,
		});
		return items;
	}

	async downloadStorageItemsUser(
		appId: string,
		prefixes: string[],
	): Promise<IStorageItemActionResult[]> {
		const local = await this.backend.storesFilesLocally(appId);

		if (!local) {
			if (
				!this.backend.profile ||
				!this.backend.auth ||
				!this.backend.queryClient
			) {
				throw new Error("Backend is not properly initialized for deletion.");
			}

			const profile = this.backend.profile;
			const auth = this.backend.auth;
			// The route caps a request at MAX_PREFIXES and rejects anything
			// larger, so a large selection goes over in batches.
			// Keep the returned URLs because storage files can be overwritten.
			return requestPrefixesInBatches(
				prefixes,
				async (batch) =>
					fetcher<IStorageItemActionResult[]>(
						profile,
						`apps/${appId}/data/user/download`,
						{
							method: "POST",
							body: JSON.stringify({ prefixes: batch }),
						},
						auth,
					),
				{ errorMessage: "Download failed" },
			);
		}

		const items = await invoke<IStorageItemActionResult[]>("storage_user_get", {
			appId: appId,
			prefixes: prefixes,
		});
		return items;
	}

	async uploadStorageItems(
		appId: string,
		prefix: string,
		files: File[],
		onProgress?: BulkUploadProgressCallback,
		options?: IStorageUploadOptions,
	): Promise<void> {
		await this.uploadInternal(appId, prefix, files, "app", onProgress, options);
	}

	async uploadStorageItemsUser(
		appId: string,
		prefix: string,
		files: File[],
		onProgress?: BulkUploadProgressCallback,
		options?: IStorageUploadOptions,
	): Promise<void> {
		await this.uploadInternal(
			appId,
			prefix,
			files,
			"user",
			onProgress,
			options,
		);
	}

	/**
	 * Offline apps write straight to disk through the Tauri storage commands;
	 * hosted apps go through presigned URLs the API mints in capped batches.
	 * Both feed the same orchestrator, so retries, bounded concurrency and
	 * byte-weighted progress behave identically either way — only resolving a
	 * destination and moving the bytes differ.
	 */
	private async uploadInternal(
		appId: string,
		prefix: string,
		files: File[],
		scope: StorageScope,
		onProgress?: BulkUploadProgressCallback,
		options?: IStorageUploadOptions,
	): Promise<void> {
		const local = await this.backend.storesFilesLocally(appId);
		const result = local
			? await this.uploadOffline(
					appId,
					prefix,
					files,
					scope,
					onProgress,
					options,
				)
			: await this.uploadSigned(
					appId,
					prefix,
					files,
					scope,
					onProgress,
					options,
				);

		assertBulkUploadSucceeded(result);
	}

	private async uploadSigned(
		appId: string,
		prefix: string,
		files: File[],
		scope: StorageScope,
		onProgress?: BulkUploadProgressCallback,
		options?: IStorageUploadOptions,
	): Promise<IBulkUploadResult> {
		const { profile, auth, queryClient } = this.backend;
		if (!profile || !auth || !queryClient) {
			throw new Error("Backend is not properly initialized for uploading.");
		}

		const endpoint =
			scope === "user" ? `apps/${appId}/data/user` : `apps/${appId}/data`;

		const tasks = toUploadTasks(prefix, files);
		const sizes = new Map(tasks.map((task) => [task.path, task.file.size]));
		return runBulkUpload<IStorageItemActionResult & { url: string }>(
			tasks,
			{
				prepare: async (paths, signal) => {
					const signed = await fetcher<IStorageItemActionResult[]>(
						profile,
						endpoint,
						{
							method: "PUT",
							body: JSON.stringify({
								prefixes: paths,
								sizes: paths.map((path) => sizes.get(path)),
							}),
							signal,
						},
						auth,
					);
					const targets = new Map<
						string,
						IStorageItemActionResult & { url: string }
					>();
					for (const entry of signed) {
						if (entry.url)
							targets.set(entry.prefix, { ...entry, url: entry.url });
						else if (entry.error) {
							console.warn(
								`Failed to sign upload for ${entry.prefix}: ${entry.error}`,
							);
						}
					}
					return targets;
				},
				send: (target, task, onBytes, signal) =>
					uploadToSignedUrl(target.url, task.file, {
						onBytes,
						signal,
						fields: target.fields,
					}),
			},
			{ onProgress, signal: options?.signal },
		);
	}

	private async uploadOffline(
		appId: string,
		prefix: string,
		files: File[],
		scope: StorageScope,
		onProgress?: BulkUploadProgressCallback,
		options?: IStorageUploadOptions,
	): Promise<IBulkUploadResult> {
		const command = scope === "user" ? "storage_user_add" : "storage_add";

		// Forward slashes, not the platform separator. `storage_add` hands the
		// prefix to `construct_upload`, which splits on '/' alone
		// (packages/storage/src/files/store.rs), so a Windows `join` result
		// would arrive as one long segment and flatten the folder structure.
		// Sharing the online path's helper also drops one IPC round trip per
		// file, which is what used to stall a large folder before its first
		// byte reached disk.
		return runBulkUpload<string>(
			toUploadTasks(prefix, files),
			{
				prepare: async (paths) => {
					const resolved = await Promise.all(
						paths.map(
							async (path) =>
								[
									path,
									await invoke<string>(command, { appId, prefix: path }),
								] as const,
						),
					);
					return new Map(resolved);
				},
				send: async (url, task, onBytes, signal) => {
					if (isLocalAssetUrl(url)) {
						await writeLocalFile(url, task.file, onBytes, signal);
						return;
					}
					await uploadToSignedUrl(url, task.file, { onBytes, signal });
				},
			},
			{
				onProgress,
				signal: options?.signal,
				concurrency: LOCAL_WRITE_CONCURRENCY,
				// One destination per `invoke`, so a batch buys nothing here and
				// a smaller one starts the first write sooner.
				batchSize: LOCAL_WRITE_CONCURRENCY * 4,
			},
		);
	}

	async writeStorageItems(items: IStorageItemActionResult[]) {
		for (const file of items) {
			const fileName = storageDisplayName(file.prefix);
			const path = await save({
				canCreateDirectories: true,
				title: fileName || "Download File",
				defaultPath: fileName || undefined,
			});

			if (path && file.url) {
				// Fetch before truncating, so a failed download never empties the target file.
				const fileStream = await fetch(file.url);
				if (!fileStream.ok) {
					throw new Error(
						`Downloading ${file.prefix} failed with HTTP ${fileStream.status}`,
					);
				}
				const reader = fileStream.body?.getReader();
				if (!reader) {
					console.error(`Failed to read file stream for ${file.prefix}`);
					continue;
				}

				const fileHandle = await open(path, {
					create: true,
					write: true,
					truncate: true,
				});

				try {
					while (true) {
						const { done, value } = await reader.read();
						if (done) break;

						await fileHandle.write(value);
					}
				} finally {
					reader.releaseLock();
					await fileHandle.close();
				}
			}
		}
	}
}
