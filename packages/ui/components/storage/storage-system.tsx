"use client";

import { useTranslation } from "@flow-like/locales";
import { isCancelledError } from "@tanstack/react-query";
import { PencilIcon } from "lucide-react";
import type { ReactNode, RefObject } from "react";
import {
	Suspense,
	lazy,
	useCallback,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import {
	BulkUploadPartialFailureError,
	type BulkUploadProgressCallback,
	type IStorageItem,
	type IStorageListOptions,
	type IStorageUploadOptions,
	storageDisplayName,
	useBackend,
	useInvoke,
	useQueryClient,
} from "../..";
import { asArray } from "../../lib/response-shape";
import {
	decodeStorageSegment,
	normalizeStorageLocation,
} from "../../lib/storage-tree";
import { cn } from "../../lib/utils";
import type { ILockedItem } from "../../state/backend-state/locked-storage-state";
import {
	Button,
	Dialog,
	DialogContent,
	DialogTitle,
	FilePreviewer,
	Input,
	ResizableHandle,
	ResizablePanel,
	ResizablePanelGroup,
	canPreview,
	isAudio,
	isCode,
	isImage,
	isPdf,
	isText,
	isVideo,
} from "../ui";
import { craftViewer } from "./craft-viewers";
import { LockedFileRow } from "./locked-file-row";
import { LockedStorageLayer } from "./locked-storage-dialogs";
import {
	type ILockedStorageEntry,
	isLockedEntry,
} from "./locked-storage-entries";
import { LockedVersionList } from "./locked-version-list";
import { saveUrlAsFile } from "./save-download";
import { StorageFolderBar } from "./storage-breadcrumbs";
import { createStorageCraftFile, storageCraftSaveName } from "./storage-craft";
import { isStorageDocx } from "./storage-docx";
import { useStorageDocxHistory } from "./storage-docx-history";
import { FileOrFolder } from "./storage-file-or-folder";
import { type StorageItemVariant, StorageListing } from "./storage-list";
import { StoragePreviewBar } from "./storage-preview-bar";
import {
	type StorageAddActions,
	StorageDropHint,
	StorageEmptyState,
	StorageToolbar,
} from "./storage-toolbar";
import {
	IDLE_UPLOAD_PROGRESS,
	type IUploadProgressState,
	UploadProgressPanel,
} from "./storage-upload-progress";
import { useLockedStorage } from "./use-locked-storage";
import { useStorageDrop } from "./use-storage-drop";

const CraftDocument = lazy(() =>
	import("./craft-document").then((module) => ({
		default: module.CraftDocument,
	})),
);
const WordcraftDocument = lazy(() =>
	import("./wordcraft-document").then((module) => ({
		default: module.WordcraftDocument,
	})),
);

const EMPTY_PREVIEW = {
	url: "",
	file: "",
	folder: "",
	appId: "",
	storageScopeKey: "",
	/** Display name when `file` is not a storage path. */
	name: "",
	/** Locked files preview read-only and never open an editor. */
	locked: false,
};

function hasInlineMediaPreview(file: string) {
	const filename = storageDisplayName(file);
	return (
		isPdf(file, filename) ||
		isImage(file, filename) ||
		isAudio(file, filename) ||
		isVideo(file, filename)
	);
}

interface StorageOperationResult {
	prefix: string;
	url?: string;
	error?: string;
}

const NO_VIRTUAL_FOLDERS: string[] = [];

const NARROW_CONTAINER_PX = 720;

function useNarrowContainer(ref: RefObject<HTMLElement | null>) {
	const [narrow, setNarrow] = useState(false);
	useEffect(() => {
		const element = ref.current;
		if (!element || typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(([entry]) => {
			const width = entry?.contentRect.width ?? 0;
			setNarrow(width > 0 && width < NARROW_CONTAINER_PX);
		});
		observer.observe(element);
		return () => observer.disconnect();
	}, [ref]);
	return narrow;
}

interface StorageOperations {
	listStorageItems: (
		appId: string,
		prefix: string,
		options?: IStorageListOptions,
	) => Promise<IStorageItem[]>;
	deleteStorageItems: (appId: string, prefixes: string[]) => Promise<void>;
	renameStorageItem: (
		appId: string,
		prefix: string,
		newName: string,
		isDir: boolean,
	) => Promise<void>;
	downloadStorageItems: (
		appId: string,
		prefixes: string[],
	) => Promise<StorageOperationResult[]>;
	uploadStorageItems: (
		appId: string,
		prefix: string,
		files: File[],
		onProgress?: BulkUploadProgressCallback,
		options?: IStorageUploadOptions,
	) => Promise<void>;
	writeStorageItems?: (items: StorageOperationResult[]) => Promise<void>;
}

export function StorageSystem({
	appId,
	prefix,
	updatePrefix,
	fileToUrl,
	title,
	rootLabel,
	menuItems,
	storageScopeKey = "shared",
	operations,
	revealInExplorer,
	openWithApp,
	listAppsForFile,
	enableDocx = false,
	enableCraftEditors = false,
	canWrite = true,
}: Readonly<{
	appId: string;
	prefix: string;
	updatePrefix: (prefix: string) => void;
	fileToUrl: (prefix: string) => Promise<string>;
	/** A heading over the browser; hosts that already name the place leave it out. */
	title?: string;
	/** What the top level is called in the back row and the path menu. */
	rootLabel?: string;
	/** Host entries appended to the ⋯ menu, as `DropdownMenuItem`s. */
	menuItems?: ReactNode;
	storageScopeKey?: string;
	operations?: StorageOperations;
	revealInExplorer?: (location: string) => void;
	openWithApp?: (location: string, appPath?: string) => void;
	listAppsForFile?: (
		location: string,
	) => Promise<import("./storage-file-or-folder").AppEntry[]>;
	enableDocx?: boolean;
	enableCraftEditors?: boolean;
	canWrite?: boolean;
}>) {
	// Responsive helper: detect small screens (<= Tailwind 'sm')
	const useIsSmallScreen = () => {
		const [isSmall, setIsSmall] = useState(false);
		useEffect(() => {
			if (typeof window === "undefined") return;
			const mql = window.matchMedia("(max-width: 640px)");
			const onChange = (e: MediaQueryListEvent) => setIsSmall(e.matches);
			const legacyOnChange = () => setIsSmall(mql.matches);
			// Set initial
			setIsSmall(mql.matches);
			// Subscribe (support older Safari)
			try {
				mql.addEventListener("change", onChange);
			} catch {
				// Fallback for Safari < 14
				// @ts-ignore
				mql.addListener(legacyOnChange);
			}
			return () => {
				try {
					mql.removeEventListener("change", onChange);
				} catch {
					// Fallback for Safari < 14
					// @ts-ignore
					mql.removeListener(legacyOnChange);
				}
			};
		}, []);
		return isSmall;
	};
	const viewportSmall = useIsSmallScreen();
	const rootRef = useRef<HTMLDivElement>(null);
	const narrowContainer = useNarrowContainer(rootRef);
	const isSmallScreen = viewportSmall || narrowContainer;
	const { t } = useTranslation("common");
	const fileReference = useRef<HTMLInputElement>(null);
	const folderReference = useRef<HTMLInputElement>(null);
	const cameraReference = useRef<HTMLInputElement>(null);
	const backend = useBackend();
	const queryClient = useQueryClient();
	const storageApi = useMemo<StorageOperations>(
		() => ({
			listStorageItems: (targetAppId, targetPrefix, options) =>
				operations?.listStorageItems(targetAppId, targetPrefix, options) ??
				backend.storageState.listStorageItems(
					targetAppId,
					targetPrefix,
					options,
				),
			deleteStorageItems: (targetAppId, prefixes) =>
				operations?.deleteStorageItems(targetAppId, prefixes) ??
				backend.storageState.deleteStorageItems(targetAppId, prefixes),
			renameStorageItem: (targetAppId, targetPrefix, newName, isDir) =>
				operations?.renameStorageItem(
					targetAppId,
					targetPrefix,
					newName,
					isDir,
				) ??
				backend.storageState.renameStorageItem(
					targetAppId,
					targetPrefix,
					newName,
					isDir,
				),
			downloadStorageItems: (targetAppId, prefixes) =>
				operations?.downloadStorageItems(targetAppId, prefixes) ??
				backend.storageState.downloadStorageItems(targetAppId, prefixes),
			uploadStorageItems: (
				targetAppId,
				targetPrefix,
				files,
				onProgress,
				uploadOptions,
			) =>
				operations?.uploadStorageItems(
					targetAppId,
					targetPrefix,
					files,
					onProgress,
					uploadOptions,
				) ??
				backend.storageState.uploadStorageItems(
					targetAppId,
					targetPrefix,
					files,
					onProgress,
					uploadOptions,
				),
			writeStorageItems:
				operations?.writeStorageItems ??
				backend.storageState.writeStorageItems?.bind(backend.storageState),
		}),
		[backend.storageState, operations],
	);
	const [preview, setPreview] = useState(EMPTY_PREVIEW);
	const previewToolTarget =
		preview.appId === appId && preview.storageScopeKey === storageScopeKey
			? {
					appId: preview.appId,
					surfaceId: `storage:${preview.storageScopeKey}`,
					componentId: preview.file,
				}
			: undefined;
	const [inlineEditorOpen, setInlineEditorOpen] = useState(false);
	const editorFor = useCallback(
		(file: string) =>
			enableCraftEditors || (enableDocx && isStorageDocx(file))
				? craftViewer(file)
				: undefined,
		[enableCraftEditors, enableDocx],
	);
	const conversionTarget = useRef({ source: "", id: "" });
	const docxDirty = useRef(false);
	const docxBusy = useRef(false);
	const previewRequest = useRef(0);
	const onDocxDirtyChange = useCallback((dirty: boolean) => {
		docxDirty.current = dirty;
	}, []);
	const onDocxBusyChange = useCallback((busy: boolean) => {
		docxBusy.current = busy;
	}, []);
	const confirmPreviewLeave = useCallback(() => {
		if (docxBusy.current) {
			toast.info("Wait for the document to finish saving.");
			return false;
		}
		return (
			!docxDirty.current || window.confirm("Discard unsaved document changes?")
		);
	}, []);
	const dismissPreview = useCallback(() => {
		previewRequest.current++;
		docxDirty.current = false;
		setInlineEditorOpen(false);
		setPreview(EMPTY_PREVIEW);
	}, []);
	const { openHistory, closeHistory } = useStorageDocxHistory(
		confirmPreviewLeave,
		dismissPreview,
	);
	const closePreview = useCallback(async () => {
		if (!confirmPreviewLeave() || !(await closeHistory())) return false;
		dismissPreview();
		return true;
	}, [closeHistory, confirmPreviewLeave, dismissPreview]);
	const navigatePrefix = useCallback(
		async (nextPrefix: string) => {
			if (await closePreview()) updatePrefix(nextPrefix);
		},
		[closePreview, updatePrefix],
	);
	useEffect(() => {
		const protectDocument = (event: BeforeUnloadEvent) => {
			if (!docxDirty.current && !docxBusy.current) return;
			event.preventDefault();
			event.returnValue = "";
		};
		const protectLinkNavigation = (event: MouseEvent) => {
			if (
				(!docxDirty.current && !docxBusy.current) ||
				event.button !== 0 ||
				event.metaKey ||
				event.ctrlKey ||
				event.shiftKey ||
				event.altKey
			)
				return;
			const anchor =
				event.target instanceof Element
					? event.target.closest("a[href]")
					: null;
			if (
				!(anchor instanceof HTMLAnchorElement) ||
				anchor.download ||
				anchor.target === "_blank"
			)
				return;
			const destination = new URL(anchor.href, window.location.href);
			if (
				destination.pathname === window.location.pathname &&
				destination.search === window.location.search
			)
				return;
			if (!confirmPreviewLeave()) {
				event.preventDefault();
				event.stopImmediatePropagation();
			}
		};
		window.addEventListener("beforeunload", protectDocument);
		document.addEventListener("click", protectLinkNavigation, true);
		return () => {
			window.removeEventListener("beforeunload", protectDocument);
			document.removeEventListener("click", protectLinkNavigation, true);
		};
	}, [confirmPreviewLeave]);
	const [uploadProgress, setUploadProgress] =
		useState<IUploadProgressState>(IDLE_UPLOAD_PROGRESS);
	const uploadAbort = useRef<AbortController | null>(null);
	const files = useInvoke(
		storageApi.listStorageItems,
		storageApi,
		[appId, prefix],
		true,
		[storageScopeKey],
	);
	const refreshFiles = useCallback(async () => {
		const queryKey = [
			storageApi.listStorageItems.name || "backendFn",
			appId,
			prefix,
			storageScopeKey,
		];
		try {
			// A listing started before the mutation must not replace its result.
			await queryClient.cancelQueries({ queryKey, exact: true });
			await queryClient.invalidateQueries({
				queryKey,
				exact: true,
				refetchType: "none",
			});
			return await queryClient.fetchQuery({
				queryKey,
				queryFn: () =>
					storageApi.listStorageItems(appId, prefix, { refresh: true }),
				staleTime: 0,
			});
		} catch (error) {
			if (isCancelledError(error)) return;
			console.error("Failed to refresh storage:", error);
			toast.error("Failed to refresh files");
		}
	}, [queryClient, storageApi, appId, prefix, storageScopeKey]);

	// ---------- Virtual folders (sessionStorage) ----------
	const [creatingFolder, setCreatingFolder] = useState(false);
	const [newFolderName, setNewFolderName] = useState("");
	const [virtualFolders, setVirtualFolders] = useState<{
		storeKey: string;
		parentKey: string;
		names: string[];
	} | null>(null);

	const storeKey = useMemo(
		() => `vfolders:${storageScopeKey}:${appId}`,
		[appId, storageScopeKey],
	);
	const normalizePrefix = useCallback(
		(p: string) => p.replace(/^\/+|\/+$/g, ""),
		[],
	);
	const currentParentKey = useMemo(
		() => normalizePrefix(prefix),
		[prefix, normalizePrefix],
	);
	const virtualFoldersHere =
		virtualFolders?.storeKey === storeKey &&
		virtualFolders.parentKey === currentParentKey
			? virtualFolders.names
			: NO_VIRTUAL_FOLDERS;
	const backendFolderNames = useMemo(
		() =>
			new Set(
				asArray(files.data)
					.filter((file) => file.is_dir)
					.map((file) => storageDisplayName(file.location)),
			),
		[files.data],
	);

	type VFMap = Record<string, string[]>; // parentPrefix -> [childFolderNames]
	const readVF = useCallback((): VFMap => {
		try {
			const raw = sessionStorage.getItem(storeKey);
			return raw ? (JSON.parse(raw) as VFMap) : {};
		} catch {
			return {};
		}
	}, [storeKey]);
	const writeVF = useCallback(
		(map: VFMap) => {
			try {
				sessionStorage.setItem(storeKey, JSON.stringify(map));
			} catch {
				// ignore
			}
		},
		[storeKey],
	);

	useEffect(() => {
		const map = readVF();
		const stored = map[currentParentKey] ?? [];
		const names = stored.filter(
			(name) => !backendFolderNames.has(storageDisplayName(name)),
		);
		// Once storage lists a folder, its session placeholder is no longer needed.
		if (names.length !== stored.length) {
			if (names.length > 0) map[currentParentKey] = names;
			else delete map[currentParentKey];
			writeVF(map);
		}
		setVirtualFolders({ storeKey, parentKey: currentParentKey, names });
	}, [backendFolderNames, currentParentKey, readVF, storeKey, writeVF]);

	const addVirtualFolder = useCallback(
		(name: string) => {
			const clean = name.trim();
			if (!clean) {
				toast.error("Folder name cannot be empty");
				return false;
			}
			if (/^[.]{1,2}$/.test(clean)) {
				toast.error("Reserved name");
				return false;
			}
			if (/[\\\/:*?"<>|]/.test(clean)) {
				toast.error("Invalid characters in name");
				return false;
			}

			// check duplicates against visible folders (backend + virtual)
			const existingFolderNames = new Set(
				Array.from(backendFolderNames, (name) => name.toLowerCase()),
			);
			for (const v of virtualFoldersHere)
				existingFolderNames.add(storageDisplayName(v).toLowerCase());
			if (existingFolderNames.has(storageDisplayName(clean).toLowerCase())) {
				toast.error("A folder with that name already exists");
				return false;
			}

			const all = readVF();
			const next = new Set(all[currentParentKey] ?? []);
			next.add(clean);
			all[currentParentKey] = Array.from(next);
			writeVF(all);
			setVirtualFolders({
				storeKey,
				parentKey: currentParentKey,
				names: all[currentParentKey],
			});
			toast.success("Folder created");
			return true;
		},
		[
			backendFolderNames,
			virtualFoldersHere,
			currentParentKey,
			readVF,
			storeKey,
			writeVF,
		],
	);

	const locked = useLockedStorage({
		appId,
		prefix,
		storageScopeKey,
		canWrite,
		storageItems: files.data,
		writeStorageItems: storageApi.writeStorageItems,
	});

	// Merge backend items with locked entries and virtual folders for current prefix
	const filesWithVirtual = useMemo<IStorageItem[]>(() => {
		const base = [...asArray(files.data), ...locked.entries];
		const have = new Set(base.map((file) => storageDisplayName(file.location)));
		const basePrefixNorm = normalizePrefix(prefix);
		const locFor = (name: string) =>
			basePrefixNorm ? `${basePrefixNorm}/${name}` : name;
		const virtualItems: IStorageItem[] = virtualFoldersHere
			.filter((name) => !have.has(storageDisplayName(name)))
			.map(
				(name) =>
					({
						location: locFor(name),
						is_dir: true,
						size: 0,
						last_modified: new Date().toISOString(),
					}) as IStorageItem,
			);
		return [...base, ...virtualItems];
	}, [files.data, locked.entries, virtualFoldersHere, prefix, normalizePrefix]);

	const renameInputId = useId();
	const renameContext = JSON.stringify([appId, storageScopeKey, prefix]);
	const latestRenameContext = useRef(renameContext);
	latestRenameContext.current = renameContext;
	const [renameTarget, setRenameTarget] = useState<{
		file: IStorageItem;
		context: string;
	} | null>(null);
	const [renameName, setRenameName] = useState("");
	const [renameError, setRenameError] = useState("");
	const [renaming, setRenaming] = useState(false);
	const renamePending = useRef(false);
	const activeRename =
		renameTarget?.context === renameContext ? renameTarget : null;
	useEffect(() => {
		setRenameTarget((current) =>
			current?.context === renameContext ? current : null,
		);
	}, [renameContext]);

	const startRename = useCallback(
		(file: IStorageItem) => {
			if (!canWrite || renamePending.current) return;
			setRenameName(storageDisplayName(file.location));
			setRenameError("");
			setRenameTarget({ file, context: renameContext });
		},
		[canWrite, renameContext],
	);

	const refreshAfterRename = useCallback(
		async (source: string, isDir: boolean) => {
			const listName =
				(storageScopeKey === "user"
					? backend.storageState.listStorageItemsUser
					: backend.storageState.listStorageItems
				).name || "backendFn";
			const queries = queryClient.getQueryCache().findAll({
				predicate: ({ queryKey }) =>
					queryKey[1] === appId &&
					typeof queryKey[2] === "string" &&
					((queryKey.length === 4 &&
						queryKey[0] === "listStorageItems" &&
						queryKey[3] === storageScopeKey) ||
						(queryKey.length === 3 &&
							queryKey[0] === listName &&
							(storageScopeKey === "shared" || storageScopeKey === "user"))),
			});
			const results = await Promise.allSettled(
				queries.map(async ({ queryKey }) => {
					await queryClient.cancelQueries({ queryKey, exact: true });
					await queryClient.invalidateQueries({
						queryKey,
						exact: true,
						refetchType: "none",
					});
					const directory = normalizePrefix(queryKey[2] as string);
					if (
						isDir &&
						(directory === source || directory.startsWith(`${source}/`))
					) {
						// Expanded folders must stop exposing paths removed by the rename.
						queryClient.setQueryData(queryKey, []);
						return;
					}
					await queryClient.fetchQuery({
						queryKey,
						queryFn: () =>
							storageApi.listStorageItems(appId, queryKey[2] as string, {
								refresh: true,
							}),
						staleTime: 0,
					});
				}),
			);
			if (results.some((result) => result.status === "rejected")) {
				toast.error("Renamed, but some folders could not be refreshed");
			}
			return await refreshFiles();
		},
		[
			appId,
			backend.storageState,
			normalizePrefix,
			queryClient,
			refreshFiles,
			storageApi,
			storageScopeKey,
		],
	);

	const submitRename = async () => {
		if (!canWrite || !activeRename || renamePending.current) return;
		const { file } = activeRename;
		const oldName = storageDisplayName(file.location);
		if (!renameName.trim()) {
			setRenameError("Name cannot be empty");
			return;
		}
		if (
			renameName === "." ||
			renameName === ".." ||
			/[\\/\p{Cc}]/u.test(renameName)
		) {
			setRenameError(
				"Use a name without slashes, control characters, or dot segments",
			);
			return;
		}
		if (renameName === oldName) {
			setRenameTarget(null);
			return;
		}
		if (
			filesWithVirtual.some(
				(candidate) =>
					candidate.location !== file.location &&
					storageDisplayName(candidate.location).toLowerCase() ===
						renameName.toLowerCase(),
			)
		) {
			setRenameError("A file or folder with that name already exists");
			return;
		}
		const source = normalizeStorageLocation(file.location, prefix);
		const previewPath = preview.file
			? normalizeStorageLocation(preview.file, preview.folder)
			: "";
		const renamingPreview =
			previewPath === source ||
			(file.is_dir && previewPath.startsWith(`${source}/`));
		renamePending.current = true;
		setRenaming(true);
		setRenameError("");
		let renameAttempted = false;
		try {
			if (renamingPreview && !confirmPreviewLeave()) {
				return;
			}
			// A download already in flight still refers to the old location.
			previewRequest.current++;
			const virtualOnly =
				file.is_dir &&
				virtualFoldersHere.some(
					(name) => storageDisplayName(name) === oldName,
				) &&
				!backendFolderNames.has(oldName);
			if (!virtualOnly) {
				renameAttempted = true;
				await storageApi.renameStorageItem(
					appId,
					source,
					renameName,
					!!file.is_dir,
				);
			}
			if (
				renamingPreview &&
				latestRenameContext.current === activeRename.context
			) {
				docxDirty.current = false;
				await closeHistory();
				dismissPreview();
			}
			const renamedItems = virtualOnly
				? undefined
				: await refreshAfterRename(source, !!file.is_dir);
			if (file.is_dir) {
				const renamedFolder = renamedItems?.find(
					(candidate) =>
						candidate.is_dir &&
						storageDisplayName(candidate.location) === renameName,
				);
				const destination = normalizeStorageLocation(
					renamedFolder?.location ?? renameName,
					prefix,
				);
				const folders = readVF();
				const moved: VFMap = Object.create(null);
				for (const [parent, names] of Object.entries(folders)) {
					const nextParent =
						parent === source || parent.startsWith(`${source}/`)
							? `${destination}${parent.slice(source.length)}`
							: parent;
					moved[nextParent] =
						parent === currentParentKey
							? names.map((name) =>
									storageDisplayName(name) === oldName ? renameName : name,
								)
							: names;
				}
				writeVF(moved);
				if (latestRenameContext.current === activeRename.context) {
					setVirtualFolders({
						storeKey,
						parentKey: currentParentKey,
						names: moved[currentParentKey] ?? [],
					});
				}
			}
			setRenameTarget((current) => (current === activeRename ? null : current));
			toast.success(file.is_dir ? "Folder renamed" : "File renamed");
		} catch (error) {
			setRenameError(
				error instanceof Error
					? error.message
					: typeof error === "string"
						? error
						: "Failed to rename item",
			);
			// A failed cloud folder rename can leave some destination copies.
			if (renameAttempted) await refreshFiles();
		} finally {
			renamePending.current = false;
			setRenaming(false);
		}
	};

	const [searchQuery, setSearchQuery] = useState("");
	const [viewMode, setViewMode] = useState<"grid" | "list">("list");
	const [sortBy, setSortBy] = useState<"name" | "date" | "size" | "type">(
		"name",
	);
	const [sortOrder, setSortOrder] = useState<"asc" | "desc">("asc");
	const [isPreviewMaximized, setIsPreviewMaximized] = useState(false);

	const cancelUpload = useCallback(() => {
		uploadAbort.current?.abort();
	}, []);

	const processFiles = useCallback(
		async (inputFiles: File[]) => {
			if (inputFiles.length === 0) return;
			const fileList = Array.from(inputFiles);

			const controller = new AbortController();
			uploadAbort.current = controller;

			setUploadProgress({
				isUploading: true,
				progress: 0,
				fileCount: fileList.length,
				currentFile: fileList[0]?.name || "",
			});

			const settle = () => setUploadProgress(IDLE_UPLOAD_PROGRESS);

			try {
				await storageApi.uploadStorageItems(
					appId,
					prefix,
					fileList,
					(progress, detail) => {
						setUploadProgress((prev) => ({
							...prev,
							progress,
							detail,
							currentFile: detail?.currentFile ?? prev.currentFile,
						}));
					},
					{ signal: controller.signal },
				);

				settle();
				if (controller.signal.aborted) {
					toast.info("Upload cancelled");
				} else {
					toast.success(
						fileList.length === 1
							? "File uploaded successfully"
							: `${fileList.length.toLocaleString()} files uploaded successfully`,
					);
				}
			} catch (error) {
				console.error(error);
				settle();
				// A run the user stopped is not a failure, even if the files it
				// had already given up on surface as one.
				if (controller.signal.aborted) {
					toast.info("Upload cancelled");
				} else if (error instanceof BulkUploadPartialFailureError) {
					const { uploaded, failed } = error.result;
					toast.error(
						`${failed.length.toLocaleString()} of ${(uploaded + failed.length).toLocaleString()} files failed to upload`,
						{ description: `${failed[0]?.path}: ${failed[0]?.error}` },
					);
				} else {
					toast.error("Failed to upload files", {
						description: error instanceof Error ? error.message : undefined,
					});
				}
			} finally {
				uploadAbort.current = null;
				// Always refetch: a cancelled or partial run still wrote files.
				void refreshFiles();
			}
		},
		[prefix, storageApi, appId, refreshFiles],
	);

	const loadFile = useCallback(
		async (file: string) => {
			if (preview.file === file) {
				closePreview();
				return;
			}
			if (!confirmPreviewLeave()) return;
			const request = ++previewRequest.current;

			const url = await storageApi.downloadStorageItems(appId, [file]);
			if (request !== previewRequest.current) return;

			if (url.length === 0 || !url[0]?.url) {
				toast.error("Failed to load file preview");
				return;
			}

			const fileUrl = url[0].url;
			const viewer = editorFor(file);
			if (viewer && !hasInlineMediaPreview(file)) openHistory();
			else if (!(await closeHistory())) return;
			if (request !== previewRequest.current) return;

			docxDirty.current = false;
			setInlineEditorOpen(false);
			conversionTarget.current = { source: file, id: crypto.randomUUID() };
			setPreview({
				...EMPTY_PREVIEW,
				url: fileUrl,
				file,
				folder: prefix,
				appId,
				storageScopeKey,
			});
		},
		[
			appId,
			closeHistory,
			closePreview,
			confirmPreviewLeave,
			editorFor,
			openHistory,
			prefix,
			preview.file,
			storageApi,
			storageScopeKey,
		],
	);

	const saveDocx = useCallback(
		async (file: File, onProgress?: BulkUploadProgressCallback) => {
			const viewer = editorFor(preview.file);
			if (!canWrite || !viewer) {
				throw new Error("You do not have permission to save this document.");
			}
			if (conversionTarget.current.source !== preview.file)
				conversionTarget.current = {
					source: preview.file,
					id: crypto.randomUUID(),
				};
			const document = createStorageCraftFile(
				file,
				preview.file,
				viewer,
				conversionTarget.current.id,
			);
			try {
				await storageApi.uploadStorageItems(
					appId,
					preview.folder,
					[document],
					onProgress,
				);
			} finally {
				await refreshFiles();
			}
			toast.success(`Saved ${storageDisplayName(document.name)}`);
		},
		[
			appId,
			canWrite,
			editorFor,
			preview.file,
			preview.folder,
			refreshFiles,
			storageApi,
		],
	);

	const saveFile = useCallback(
		async (fileContent: string) => {
			if (!preview.file) {
				toast.error("No file selected");
				return;
			}

			try {
				const blob = new Blob([fileContent], { type: "text/plain" });
				const fileName = storageDisplayName(preview.file) || "file";
				const file = new File([blob], fileName, { type: "text/plain" });

				await storageApi.uploadStorageItems(appId, prefix, [file], undefined);
			} catch (error) {
				console.error("Failed to save file:", error);
				throw error;
			} finally {
				await refreshFiles();
			}
		},
		[appId, prefix, preview.file, storageApi, refreshFiles],
	);

	const isFileEditable = useCallback((fileUrl: string, fileName?: string) => {
		return isCode(fileUrl, fileName) || isText(fileUrl, fileName);
	}, []);

	const previewName = useMemo(
		() => preview.name || storageDisplayName(preview.file),
		[preview.file, preview.name],
	);
	const previewViewer = preview.locked ? undefined : editorFor(preview.file);
	const hasInlinePreview = hasInlineMediaPreview(previewName);
	const previewEditable =
		!preview.locked && isFileEditable(preview.url, preview.file);
	const isEditorPreview =
		!!previewViewer && (!hasInlinePreview || inlineEditorOpen);
	const inlineEditAction = canWrite && previewViewer && hasInlinePreview && (
		<Button
			variant="outline"
			size="sm"
			className="h-8 rounded-full"
			aria-label={
				previewViewer.id === "pdfcraft"
					? t("storageBrowser.editPdf", "Edit PDF")
					: t("storageBrowser.editFile", "Edit file")
			}
			onClick={() => {
				openHistory();
				setInlineEditorOpen(true);
			}}
		>
			<PencilIcon className="size-4" /> {t("storageBrowser.edit", "Edit")}
		</Button>
	);

	const downloadFile = useCallback(
		async (file: string) => {
			const signedUrl = await storageApi.downloadStorageItems(appId, [file]);

			if (signedUrl.length === 0 || !signedUrl[0]?.url) {
				toast.error("Failed to load file preview");
				return;
			}

			if (storageApi.writeStorageItems) {
				await storageApi.writeStorageItems(signedUrl);
				return;
			}

			await saveUrlAsFile(
				signedUrl[0].url,
				storageDisplayName(file) || "downloaded_file",
			);
		},
		[appId, storageApi],
	);

	const openLockedFile = useCallback(
		async (entry: ILockedStorageEntry) => {
			const item = entry.lockedItem;
			const fileName = item.latest?.file_name ?? item.name;
			if (preview.file === entry.location) {
				closePreview();
				return;
			}
			if (!canPreview(fileName)) {
				locked.openDetails(item.id);
				return;
			}
			if (!confirmPreviewLeave()) return;
			const request = ++previewRequest.current;
			try {
				const ticket = await locked.downloadUrl(item);
				if (request !== previewRequest.current) return;
				if (!(await closeHistory())) return;
				docxDirty.current = false;
				setInlineEditorOpen(false);
				setPreview({
					...EMPTY_PREVIEW,
					url: ticket.url,
					file: entry.location,
					folder: prefix,
					appId,
					storageScopeKey,
					name: ticket.file_name,
					locked: true,
				});
			} catch (error) {
				console.error(`Previewing locked file ${item.id} failed:`, error);
				locked.openDetails(item.id);
			}
		},
		[
			appId,
			closeHistory,
			closePreview,
			confirmPreviewLeave,
			locked.downloadUrl,
			locked.openDetails,
			prefix,
			preview.file,
			storageScopeKey,
		],
	);

	const lockedRowActions = useMemo(() => {
		const latestTarget = (item: ILockedItem) =>
			item.latest ? { item, version: item.latest } : null;
		return {
			onDownload: (item: ILockedItem) => void locked.download(item),
			onShowVersions: (item: ILockedItem) => locked.openDetails(item.id),
			onUploadVersion: canWrite
				? (item: ILockedItem) => locked.openUpload({ item })
				: undefined,
			onExtendRetention: locked.canExtendRetention
				? (item: ILockedItem) => {
						const target = latestTarget(item);
						if (target) locked.openRetention(target);
					}
				: undefined,
			onToggleLegalHold: locked.canSetLegalHold
				? (item: ILockedItem) => {
						const target = latestTarget(item);
						if (target) void locked.toggleLegalHold(target);
					}
				: undefined,
			renderVersions: (item: ILockedItem) => (
				<LockedVersionList
					appId={locked.appId}
					item={item}
					queries={locked.queries}
					onDownload={(target, version) =>
						void locked.download(target, version)
					}
					onOpenDetails={locked.openDetails}
				/>
			),
		};
	}, [
		canWrite,
		locked.appId,
		locked.canExtendRetention,
		locked.canSetLegalHold,
		locked.download,
		locked.openDetails,
		locked.openRetention,
		locked.openUpload,
		locked.queries,
		locked.toggleLegalHold,
	]);

	const filteredFiles = useMemo(
		() =>
			filesWithVirtual?.filter((file) =>
				storageDisplayName(file.location)
					.toLowerCase()
					.includes(searchQuery.toLowerCase()),
			) ?? [],
		[filesWithVirtual, searchQuery],
	);

	const sortedFiles = useMemo(
		() =>
			[...filteredFiles].sort((a, b) => {
				const getName = (file: IStorageItem) =>
					storageDisplayName(file.location);
				const isFolder = (file: IStorageItem) => file.is_dir;

				// Always sort folders first
				if (isFolder(a) && !isFolder(b)) return -1;
				if (!isFolder(a) && isFolder(b)) return 1;

				let comparison = 0;

				switch (sortBy) {
					case "name":
						comparison = getName(a).localeCompare(getName(b));
						break;
					case "date":
						comparison =
							new Date(a.last_modified ?? 0).getTime() -
							new Date(b.last_modified ?? 0).getTime();
						break;
					case "size":
						comparison = (a.size ?? 0) - (b.size ?? 0);
						break;
					case "type": {
						const extA = getName(a).split(".").pop() ?? "";
						const extB = getName(b).split(".").pop() ?? "";
						comparison = extA.localeCompare(extB);
						break;
					}
				}

				return sortOrder === "asc" ? comparison : -comparison;
			}),
		[filteredFiles, sortBy, sortOrder],
	);

	const renderFile = useCallback(
		(
			file: IStorageItem,
			clearPreviewOnNavigate: boolean,
			variant: StorageItemVariant,
		) =>
			isLockedEntry(file) ? (
				<div
					className={cn(
						variant === "tile" && "overflow-hidden rounded-xl border bg-card",
					)}
				>
					<LockedFileRow
						item={file.lockedItem}
						highlight={preview.file === file.location}
						actions={{
							...lockedRowActions,
							onOpen: () => void openLockedFile(file),
						}}
					/>
				</div>
			) : (
				<FileOrFolder
					appId={appId}
					highlight={preview.file === file.location}
					variant={variant}
					file={file}
					previewable={editorFor(file.location) ? true : undefined}
					changePrefix={(newPrefix) => {
						if (isEditorPreview || clearPreviewOnNavigate) {
							navigatePrefix(`${prefix}/${newPrefix}`);
						} else {
							updatePrefix(`${prefix}/${newPrefix}`);
						}
					}}
					loadFile={loadFile}
					revealInExplorer={revealInExplorer}
					openWithApp={openWithApp}
					listAppsForFile={listAppsForFile}
					renameFile={canWrite ? startRename : undefined}
					deleteFile={async (target) => {
						const deletingPreview = storageDisplayName(preview.file) === target;
						if (deletingPreview && !confirmPreviewLeave()) return;
						try {
							await storageApi.deleteStorageItems(appId, [
								`${prefix}/${target}`,
							]);
							if (deletingPreview) {
								docxDirty.current = false;
								await closePreview();
							}
							toast.success("Deleted successfully");
						} catch (error) {
							console.error(error);
							toast.error("Failed to delete");
						} finally {
							await refreshFiles();
						}
					}}
					shareFile={async (target) => {
						const downloadLinks = await storageApi.downloadStorageItems(appId, [
							target,
						]);
						const firstItem = downloadLinks[0];
						if (!firstItem?.url) return;
						try {
							await navigator.clipboard.writeText(firstItem.url);
							toast.success("Copied download link to clipboard");
						} catch (error) {
							console.error("Failed to copy link to clipboard:", error);
						}
					}}
					downloadFile={(target) => {
						downloadFile(target);
					}}
				/>
			),
		[
			appId,
			canWrite,
			closePreview,
			confirmPreviewLeave,
			downloadFile,
			editorFor,
			refreshFiles,
			listAppsForFile,
			isEditorPreview,
			loadFile,
			lockedRowActions,
			navigatePrefix,
			openLockedFile,
			openWithApp,
			prefix,
			preview.file,
			revealInExplorer,
			storageApi,
			startRename,
			updatePrefix,
		],
	);

	const rootName = rootLabel ?? t("storageBrowser.files", "Files");
	const folderName = useCallback(
		(folder: string) => {
			const last = folder.split("/").filter(Boolean).pop();
			return last ? decodeStorageSegment(last) : rootName;
		},
		[rootName],
	);
	const addActions = useMemo<StorageAddActions>(
		() => ({
			onUploadFiles: () => fileReference.current?.click(),
			onUploadFolder: () => folderReference.current?.click(),
			onTakePhoto: () => cameraReference.current?.click(),
			onLockedUpload:
				locked.enabled && canWrite ? () => locked.openUpload() : undefined,
			onNewFolder: () => setCreatingFolder(true),
		}),
		[canWrite, locked.enabled, locked.openUpload],
	);
	const drop = useStorageDrop({ enabled: true, onFiles: processFiles });
	const pickFiles = useCallback(
		(event: { target: HTMLInputElement }) => {
			if (!event.target.files) return;
			processFiles(Array.from(event.target.files));
			event.target.value = "";
		},
		[processFiles],
	);
	const closeNewFolder = () => {
		setCreatingFolder(false);
		setNewFolderName("");
	};
	const createFolder = () => {
		if (addVirtualFolder(newFolderName)) closeNewFolder();
	};

	const showPreview = preview.url !== "" && !isEditorPreview;
	const previewLayer = showPreview && (isSmallScreen || isPreviewMaximized);
	const previewSplit = showPreview && !previewLayer;
	const downloadPreview = preview.locked
		? undefined
		: () => void downloadFile(preview.file);
	const previewBody = (
		<div className="min-h-0 flex-1 overflow-auto">
			<FilePreviewer
				url={preview.url}
				filename={previewName}
				editable={previewEditable}
				onSave={saveFile}
			/>
		</div>
	);
	const listEmpty = filesWithVirtual.length === 0;

	const listing = (
		<div className="relative flex min-h-0 flex-1 flex-col" {...drop.handlers}>
			{listEmpty ? (
				!files.isLoading && (
					<StorageEmptyState
						inFolder={normalizePrefix(prefix) !== ""}
						add={addActions}
					/>
				)
			) : (
				<div className="min-h-0 flex-1 overflow-y-auto px-4 pt-1 pb-4">
					<StorageListing
						items={sortedFiles}
						showRecent={!searchQuery && normalizePrefix(prefix) === ""}
						viewMode={viewMode}
						query={searchQuery}
						renderItem={(file, variant) =>
							renderFile(file, !previewSplit, variant)
						}
					/>
				</div>
			)}
			{drop.dragging && <StorageDropHint target={folderName(prefix)} />}
		</div>
	);

	return (
		<div
			ref={rootRef}
			className="@container/storage relative flex h-full max-h-full w-full flex-col overflow-hidden"
		>
			{activeRename && (
				<Dialog
					open
					onOpenChange={(open) => {
						if (!open && !renamePending.current) setRenameTarget(null);
					}}
				>
					<DialogContent aria-describedby={undefined}>
						<DialogTitle>
							{activeRename.file.is_dir
								? t("storageBrowser.renameFolder", "Rename folder")
								: t("storageBrowser.renameFile", "Rename file")}
						</DialogTitle>
						<form
							className="space-y-4"
							onSubmit={(event) => {
								event.preventDefault();
								void submitRename();
							}}
						>
							<div className="space-y-2">
								<label htmlFor={renameInputId} className="text-sm font-medium">
									{t("storageBrowser.name", "Name")}
								</label>
								<Input
									id={renameInputId}
									autoFocus
									value={renameName}
									disabled={renaming || !canWrite}
									aria-invalid={!!renameError}
									aria-describedby={
										renameError ? `${renameInputId}-error` : undefined
									}
									onFocus={(event) => {
										const extension = activeRename.file.is_dir
											? -1
											: renameName.lastIndexOf(".");
										event.target.setSelectionRange(
											0,
											extension > 0 ? extension : renameName.length,
										);
									}}
									onChange={(event) => {
										setRenameName(event.target.value);
										setRenameError("");
									}}
								/>
								{renameError && (
									<p
										id={`${renameInputId}-error`}
										role="alert"
										className="text-sm text-destructive"
									>
										{renameError}
									</p>
								)}
							</div>
							<div className="flex justify-end gap-2">
								<Button
									type="button"
									variant="outline"
									disabled={renaming}
									onClick={() => setRenameTarget(null)}
								>
									{t("storageBrowser.cancel", "Cancel")}
								</Button>
								<Button type="submit" disabled={renaming || !canWrite}>
									{renaming
										? t("storageBrowser.renaming", "Renaming…")
										: t("storageBrowser.rename", "Rename")}
								</Button>
							</div>
						</form>
					</DialogContent>
				</Dialog>
			)}
			<input
				ref={fileReference}
				type="file"
				className="hidden"
				id="file-upload"
				multiple
				onChange={pickFiles}
			/>
			<input
				ref={folderReference}
				type="file"
				className="hidden"
				id="folder-upload"
				// @ts-ignore - webkitdirectory and directory are non-standard attributes
				webkitdirectory=""
				directory=""
				multiple
				onChange={pickFiles}
			/>
			<input
				ref={cameraReference}
				type="file"
				className="hidden"
				accept="image/*"
				capture="environment"
				onChange={pickFiles}
			/>

			{uploadProgress.isUploading && (
				<UploadProgressPanel
					label={
						uploadProgress.detail
							? t(
									"storageBrowser.uploadingProgress",
									"Uploading {{done}} of {{total}} files",
									{
										done: uploadProgress.detail.completedFiles.toLocaleString(),
										total: uploadProgress.detail.totalFiles.toLocaleString(),
									},
								)
							: t("storageBrowser.uploadingFiles", {
									count: uploadProgress.fileCount,
									defaultValue_one: "Uploading {{count}} file",
									defaultValue_other: "Uploading {{count}} files",
								})
					}
					state={uploadProgress}
					cancelLabel={t("storageBrowser.cancel", "Cancel")}
					onCancel={cancelUpload}
				/>
			)}
			<LockedStorageLayer controller={locked} />

			{preview.url !== "" && isEditorPreview && (
				<Dialog
					open
					onOpenChange={(open) => {
						if (!open) closePreview();
					}}
				>
					<DialogContent
						className="flex h-[calc(100dvh-2rem)] max-w-[calc(100vw-2rem)] flex-col gap-0 overflow-hidden p-0 sm:max-w-[calc(100vw-2rem)] [&>[data-slot=dialog-close]]:top-5"
						aria-describedby={undefined}
					>
						<div className="h-full min-h-0 flex-1 overflow-hidden">
							<Suspense
								fallback={
									<div className="px-3 py-2 pr-12">
										<DialogTitle className="truncate text-base">
											{previewName}
										</DialogTitle>
										<p className="mt-2 text-sm text-muted-foreground">
											{t(
												"storageBrowser.loadingEditor",
												"Loading {{editor}}…",
												{
													editor: previewViewer?.label ?? "",
												},
											)}
										</p>
									</div>
								}
							>
								{previewViewer?.id === "wordcraft" ? (
									<WordcraftDocument
										key={preview.file}
										toolTarget={previewToolTarget}
										url={preview.url}
										filename={previewName}
										title={
											<DialogTitle className="min-w-0 truncate text-base">
												{previewName}
											</DialogTitle>
										}
										editable={canWrite}
										onSave={saveDocx}
										onDirtyChange={onDocxDirtyChange}
										onBusyChange={onDocxBusyChange}
									/>
								) : previewViewer ? (
									<CraftDocument
										key={preview.file}
										toolTarget={previewToolTarget}
										viewer={previewViewer}
										initialEditing={inlineEditorOpen}
										outputFilename={storageDisplayName(
											storageCraftSaveName(
												preview.file,
												previewViewer,
												conversionTarget.current.id,
											),
										)}
										url={preview.url}
										filename={previewName}
										title={
											<DialogTitle className="min-w-0 truncate text-base">
												{previewName}
											</DialogTitle>
										}
										editable={canWrite}
										onSave={saveDocx}
										onDirtyChange={onDocxDirtyChange}
										onBusyChange={onDocxBusyChange}
									/>
								) : null}
							</Suspense>
						</div>
					</DialogContent>
				</Dialog>
			)}

			{previewLayer && (
				<div
					className={cn(
						"inset-0 z-50 flex flex-col bg-background",
						isPreviewMaximized && !isSmallScreen ? "fixed" : "absolute",
					)}
				>
					<StoragePreviewBar
						name={previewName}
						backLabel={folderName(preview.folder)}
						onBack={isSmallScreen ? () => void closePreview() : undefined}
						actions={inlineEditAction}
						onDownload={downloadPreview}
						onMinimize={
							isSmallScreen ? undefined : () => setIsPreviewMaximized(false)
						}
						onClose={isSmallScreen ? undefined : () => void closePreview()}
					/>
					{previewBody}
				</div>
			)}

			<div
				className="flex min-h-0 flex-1 flex-col"
				inert={previewLayer || undefined}
			>
				<StorageToolbar
					title={title}
					search={searchQuery}
					onSearch={setSearchQuery}
					showSearch={!listEmpty || searchQuery !== ""}
					add={addActions}
					sortBy={sortBy}
					sortOrder={sortOrder}
					viewMode={viewMode}
					refreshing={files.isFetching}
					onSortBy={setSortBy}
					onSortOrder={setSortOrder}
					onViewMode={setViewMode}
					onRefresh={() => void refreshFiles()}
					menuItems={menuItems}
				/>
				<StorageFolderBar
					prefix={prefix}
					rootLabel={rootName}
					onNavigate={navigatePrefix}
				/>
				{creatingFolder && (
					<div className="flex shrink-0 flex-col gap-1 px-4 pb-3">
						<div className="flex items-center gap-2">
							<Input
								autoFocus
								aria-label={t("storageBrowser.folderName", "Folder name")}
								placeholder={t("storageBrowser.folderName", "Folder name")}
								value={newFolderName}
								onChange={(event) => setNewFolderName(event.target.value)}
								onKeyDown={(event) => {
									if (event.key === "Enter") createFolder();
									if (event.key === "Escape") closeNewFolder();
								}}
							/>
							<Button onClick={createFolder}>
								{t("storageBrowser.create", "Create")}
							</Button>
							<Button variant="ghost" onClick={closeNewFolder}>
								{t("storageBrowser.cancel", "Cancel")}
							</Button>
						</div>
						<p className="px-1 text-xs text-muted-foreground">
							{t(
								"storageBrowser.newFolderHint",
								"The folder stays once a file is added to it.",
							)}
						</p>
					</div>
				)}
				<ResizablePanelGroup
					direction="horizontal"
					autoSaveId="file_viewer"
					className="min-h-0 flex-1"
				>
					<ResizablePanel
						id="storage-list"
						order={1}
						minSize={25}
						className="flex min-h-0 flex-col"
					>
						{listing}
					</ResizablePanel>
					{previewSplit && (
						<>
							<ResizableHandle className="bg-transparent transition-colors hover:bg-border data-[resize-handle-state=drag]:bg-border" />
							<ResizablePanel
								id="storage-preview"
								order={2}
								minSize={25}
								className="flex min-h-0 flex-col pt-11 pr-4 pb-4"
							>
								<div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border bg-card">
									<StoragePreviewBar
										name={previewName}
										actions={inlineEditAction}
										onDownload={downloadPreview}
										onMaximize={() => setIsPreviewMaximized(true)}
										onClose={() => void closePreview()}
									/>
									{previewBody}
								</div>
							</ResizablePanel>
						</>
					)}
				</ResizablePanelGroup>
			</div>
		</div>
	);
}
