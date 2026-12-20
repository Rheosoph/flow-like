"use client";

import { useTranslation } from "@flow-like/locales";
import { type DragEvent, useCallback, useMemo, useRef, useState } from "react";
import { toast } from "sonner";

function carriesFiles(event: DragEvent) {
	return Array.from(event.dataTransfer?.types ?? []).includes("Files");
}

function readFile(entry: FileSystemFileEntry) {
	return new Promise<File>((resolve, reject) => entry.file(resolve, reject));
}

function readBatch(reader: FileSystemDirectoryReader) {
	return new Promise<FileSystemEntry[]>((resolve, reject) =>
		reader.readEntries(resolve, reject),
	);
}

/** Files under a dropped folder keep their path, as a picked folder's do. */
async function collect(
	entry: FileSystemEntry,
	parent: string,
	into: File[],
): Promise<void> {
	if (entry.isFile) {
		const file = await readFile(entry as FileSystemFileEntry);
		if (parent) {
			Object.defineProperty(file, "webkitRelativePath", {
				value: `${parent}${file.name}`,
				configurable: true,
			});
		}
		into.push(file);
		return;
	}
	if (!entry.isDirectory) return;
	const reader = (entry as FileSystemDirectoryEntry).createReader();
	const path = `${parent}${entry.name}/`;
	for (;;) {
		const batch = await readBatch(reader);
		if (batch.length === 0) return;
		for (const child of batch) await collect(child, path, into);
	}
}

async function droppedFiles(transfer: DataTransfer): Promise<File[]> {
	// Entries have to be taken while the drop event is still being handled.
	const entries = Array.from(transfer.items ?? [])
		.filter((item) => item.kind === "file")
		.map((item) => item.webkitGetAsEntry?.() ?? null);
	if (entries.length === 0 || entries.some((entry) => entry === null)) {
		return Array.from(transfer.files ?? []);
	}
	const files: File[] = [];
	for (const entry of entries) {
		if (entry) await collect(entry, "", files);
	}
	return files;
}

/** Dragging files onto the list adds them to the folder that is open. */
export function useStorageDrop({
	enabled,
	onFiles,
}: Readonly<{ enabled: boolean; onFiles: (files: File[]) => void }>) {
	const { t } = useTranslation("common");
	const [dragging, setDragging] = useState(false);
	const depth = useRef(0);

	const reset = useCallback(() => {
		depth.current = 0;
		setDragging(false);
	}, []);

	const handlers = useMemo(
		() => ({
			onDragEnter: (event: DragEvent) => {
				if (!enabled || !carriesFiles(event)) return;
				event.preventDefault();
				depth.current += 1;
				setDragging(true);
			},
			onDragOver: (event: DragEvent) => {
				if (!enabled || !carriesFiles(event)) return;
				event.preventDefault();
				event.dataTransfer.dropEffect = "copy";
			},
			onDragLeave: (event: DragEvent) => {
				if (!enabled || !carriesFiles(event)) return;
				depth.current = Math.max(0, depth.current - 1);
				if (depth.current === 0) setDragging(false);
			},
			onDrop: (event: DragEvent) => {
				if (!enabled || !carriesFiles(event)) return;
				event.preventDefault();
				reset();
				droppedFiles(event.dataTransfer)
					.then((files) => {
						if (files.length > 0) onFiles(files);
					})
					.catch((error) => {
						console.error("Reading dropped files failed:", error);
						toast.error(
							t(
								"storageBrowser.dropFailed",
								"The dropped files could not be read",
							),
						);
					});
			},
		}),
		[enabled, onFiles, reset, t],
	);

	return { dragging, handlers };
}
