import { useTranslation } from "@flow-like/locales";
import {
	ClipboardCopyIcon,
	DownloadIcon,
	EllipsisIcon,
	ExternalLinkIcon,
	FolderOpenIcon,
	PencilIcon,
	Share2Icon,
	Trash2Icon,
} from "lucide-react";
import {
	type MouseEvent as ReactMouseEvent,
	useCallback,
	useMemo,
	useState,
} from "react";
import { toast } from "sonner";
import { useInvoke } from "../../hooks";
import { type IStorageItem, storageDisplayName } from "../../lib";
import { appDenProps } from "../../lib/bot-den/app-targets";
import { buildStoragePathNodes } from "../../lib/storage-path-nodes";
import { cn } from "../../lib/utils";
import { useBackend } from "../../state/backend-state";
import {
	Badge,
	Button,
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuSeparator,
	DropdownMenuSub,
	DropdownMenuSubContent,
	DropdownMenuSubTrigger,
	DropdownMenuTrigger,
	canPreview,
} from "../ui";
import { ListRow } from "../ui/grouped-list";
import { StorageKindTile, storageFileHint, storageKind } from "./storage-kind";

export interface AppEntry {
	name: string;
	path: string;
	is_default: boolean;
}

/** Hidden until hover on wide pointer screens; always there on narrow or touch ones. */
const REVEAL_ON_HOVER =
	"opacity-0 transition-opacity @max-xl/storage:opacity-100 pointer-coarse:opacity-100 group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100";

type ItemMenuProps = Readonly<{
	file: IStorageItem;
	name: string;
	className?: string;
	onOpenChange: (open: boolean) => void;
	copyPath: () => void;
	shareFile?: (file: string, e: ReactMouseEvent) => void;
	deleteFile?: (file: string) => void;
	renameFile?: (file: IStorageItem) => void;
	downloadFile?: (file: string) => void;
	revealInExplorer?: (location: string) => void;
	openWithApp?: (location: string, appPath?: string) => void;
	listAppsForFile?: (location: string) => Promise<AppEntry[]>;
}>;

function stop(event: {
	preventDefault: () => void;
	stopPropagation: () => void;
}) {
	event.preventDefault();
	event.stopPropagation();
}

function ItemMenu({
	file,
	name,
	className,
	onOpenChange,
	copyPath,
	shareFile,
	deleteFile,
	renameFile,
	downloadFile,
	revealInExplorer,
	openWithApp,
	listAppsForFile,
}: ItemMenuProps) {
	const { t } = useTranslation("common");
	const isDir = !!file.is_dir;
	const leaf = file.location.split("/").pop() ?? "";
	return (
		<DropdownMenu onOpenChange={onOpenChange}>
			<DropdownMenuTrigger asChild>
				<Button
					type="button"
					aria-label={
						isDir
							? t(
									"storageBrowser.folderActionsFor",
									"Folder actions for {{name}}",
									{
										name,
									},
								)
							: t(
									"storageBrowser.fileActionsFor",
									"File actions for {{name}}",
									{
										name,
									},
								)
					}
					className={cn("size-8 shrink-0 rounded-full", className)}
					variant="ghost"
					size="icon"
					onClick={stop}
				>
					<EllipsisIcon className="size-4" aria-hidden />
				</Button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align="end" className="min-w-52">
				<DropdownMenuLabel className="truncate text-xs text-muted-foreground">
					{name}
				</DropdownMenuLabel>
				<DropdownMenuSeparator />
				{!isDir && openWithApp && (
					<OpenWithMenu
						location={file.location}
						openWithApp={openWithApp}
						listAppsForFile={listAppsForFile}
					/>
				)}
				{revealInExplorer && (
					<DropdownMenuItem
						onClick={(event) => {
							stop(event);
							revealInExplorer(file.location);
						}}
					>
						<FolderOpenIcon className="size-4" aria-hidden />
						{t("storageBrowser.showInFileManager", "Show in file manager")}
					</DropdownMenuItem>
				)}
				<DropdownMenuItem
					onClick={(event) => {
						stop(event);
						copyPath();
					}}
				>
					<ClipboardCopyIcon className="size-4" aria-hidden />
					{t("storageBrowser.copyPath", "Copy path")}
				</DropdownMenuItem>
				{renameFile && (
					<DropdownMenuItem onSelect={() => renameFile(file)}>
						<PencilIcon className="size-4" aria-hidden />
						{t("storageBrowser.rename", "Rename")}
					</DropdownMenuItem>
				)}
				{!isDir && downloadFile && (
					<DropdownMenuItem
						onClick={(event) => {
							stop(event);
							downloadFile(file.location);
						}}
					>
						<DownloadIcon className="size-4" aria-hidden />
						{t("storageBrowser.download", "Download")}
					</DropdownMenuItem>
				)}
				{!isDir && shareFile && (
					<DropdownMenuItem
						disabled
						onClick={(event) => {
							stop(event);
							shareFile(leaf, event);
						}}
					>
						<Share2Icon className="size-4" aria-hidden />
						{t("storageBrowser.share", "Share")}
					</DropdownMenuItem>
				)}
				{deleteFile && (
					<>
						<DropdownMenuSeparator />
						<DropdownMenuItem
							variant="destructive"
							onClick={(event) => {
								stop(event);
								deleteFile(leaf);
							}}
						>
							<Trash2Icon className="size-4" aria-hidden />
							{t("storageBrowser.delete", "Delete")}
						</DropdownMenuItem>
					</>
				)}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

export function FileOrFolder({
	appId,
	file,
	highlight,
	variant = "row",
	changePrefix,
	loadFile,
	shareFile,
	deleteFile,
	renameFile,
	downloadFile,
	revealInExplorer,
	openWithApp,
	listAppsForFile,
	previewable,
}: Readonly<{
	appId: string;
	file: IStorageItem;
	highlight: boolean;
	/** A row in a grouped list, or a tile in the grid view. */
	variant?: "row" | "tile";
	changePrefix?: (prefix: string) => void;
	loadFile?: (file: string) => void;
	shareFile?: (file: string, e: ReactMouseEvent) => void;
	deleteFile?: (file: string) => void;
	renameFile?: (file: IStorageItem) => void;
	downloadFile?: (file: string) => void;
	revealInExplorer?: (location: string) => void;
	openWithApp?: (location: string, appPath?: string) => void;
	listAppsForFile?: (location: string) => Promise<AppEntry[]>;
	previewable?: boolean;
}>) {
	const { t, i18n } = useTranslation("common");
	const language = i18n.resolvedLanguage ?? i18n.language;
	const isDir = !!file.is_dir;
	const name = storageDisplayName(file.location);
	const kind = storageKind(name, isDir);
	const previewSupported = previewable ?? canPreview(file.location);
	// Both storage scopes report `location` differently — cloud sends an absolute object
	// key, desktop a relative path — so the root-relative path is recovered by stripping
	// whichever layout prefix is present, and that also tells us which scope this is.
	const relative = useMemo(() => {
		const segments = file.location.split("/").filter(Boolean);
		if (segments[0] === "apps" && segments.length >= 3) {
			return { scope: "app" as const, path: segments.slice(3).join("/") };
		}
		if (segments[0] === "users" && segments.length >= 4) {
			return { scope: "user" as const, path: segments.slice(4).join("/") };
		}
		return { scope: "app" as const, path: segments.join("/") };
	}, [file.location]);

	const denProps = appDenProps({
		kind: "storage",
		appId: relative.scope === "app" ? appId : undefined,
		id: relative.path,
		label: file.location.split("/").filter(Boolean).pop(),
	});

	const backend = useBackend();
	// Only "Copy path" needs the catalog, and copying has to happen inside the click, so
	// the read starts when the actions menu opens instead of with every listed row.
	const [actionsOpened, setActionsOpened] = useState(false);
	const loadCatalog = useCallback((open: boolean) => {
		if (open) setActionsOpened(true);
	}, []);
	const catalog = useInvoke(
		backend.boardState.getCatalog,
		backend.boardState,
		[appId],
		actionsOpened,
	);

	const copyPath = useCallback(() => {
		const fragment = buildStoragePathNodes({
			catalog: catalog.data,
			scope: relative.scope,
			path: relative.path,
		});
		if (!fragment) {
			toast.error(
				t(
					"storageBrowser.pathNodesUnavailable",
					"Path nodes are not available",
				),
			);
			return;
		}
		navigator.clipboard.writeText(
			JSON.stringify({ nodes: fragment.nodes, comments: [] }),
		);
		toast.success(t("storageBrowser.pathCopied", "Path copied to clipboard"));
	}, [catalog.data, relative, t]);

	const open = isDir
		? () => changePrefix?.(file.location.split("/").pop() ?? file.location)
		: previewSupported
			? () => loadFile?.(file.location)
			: undefined;
	const hint = isDir
		? undefined
		: storageFileHint(file.size, file.last_modified, language);

	const menu = (
		<ItemMenu
			file={file}
			name={name}
			className={REVEAL_ON_HOVER}
			onOpenChange={loadCatalog}
			copyPath={copyPath}
			shareFile={shareFile}
			deleteFile={deleteFile}
			renameFile={renameFile}
			downloadFile={downloadFile}
			revealInExplorer={revealInExplorer}
			openWithApp={openWithApp}
			listAppsForFile={listAppsForFile}
		/>
	);

	if (variant === "tile") {
		const body = (
			<>
				<StorageKindTile kind={kind} size="tile" />
				<span className="flex min-w-0 flex-col px-1">
					<span className="truncate text-sm font-medium">{name}</span>
					<span className="truncate text-xs text-muted-foreground">
						{hint || t("storageBrowser.folder", "Folder")}
					</span>
				</span>
			</>
		);
		const bodyClass = "flex w-full min-w-0 flex-col gap-2 text-left";
		return (
			<div
				{...denProps}
				className={cn(
					"group relative rounded-xl border bg-card p-2 transition-colors hover:bg-muted/40",
					highlight && "border-primary bg-muted",
				)}
			>
				{open ? (
					<button
						type="button"
						aria-current={highlight ? "page" : undefined}
						className={cn(bodyClass, "focus-visible:outline-none")}
						onClick={open}
					>
						{body}
					</button>
				) : (
					<div className={bodyClass}>{body}</div>
				)}
				<div className="absolute top-3 right-3 rounded-full bg-background/80">
					{menu}
				</div>
			</div>
		);
	}

	return (
		<div {...denProps} className="group min-w-0">
			<ListRow
				media={<StorageKindTile kind={kind} />}
				label={name}
				hint={hint}
				active={highlight}
				onOpen={open}
				trailing={menu}
				className={cn(!open && "text-muted-foreground")}
			/>
		</div>
	);
}

function OpenWithMenu({
	location,
	openWithApp,
	listAppsForFile,
}: Readonly<{
	location: string;
	openWithApp: (location: string, appPath?: string) => void;
	listAppsForFile?: (location: string) => Promise<AppEntry[]>;
}>) {
	const { t } = useTranslation("common");
	const [apps, setApps] = useState<AppEntry[]>([]);
	const [loaded, setLoaded] = useState(false);

	const loadApps = useCallback(async () => {
		if (loaded || !listAppsForFile) return;
		try {
			setApps(await listAppsForFile(location));
		} catch {
			// The plain "Open file" entry still works without the list.
		}
		setLoaded(true);
	}, [loaded, listAppsForFile, location]);

	const defaultApp = apps.find((app) => app.is_default);

	if (!listAppsForFile) {
		return (
			<DropdownMenuItem
				onClick={(event) => {
					stop(event);
					openWithApp(location);
				}}
			>
				<ExternalLinkIcon className="size-4" aria-hidden />
				{t("storageBrowser.openWithDefault", "Open with default app")}
			</DropdownMenuItem>
		);
	}

	return (
		<DropdownMenuSub onOpenChange={(open) => open && loadApps()}>
			<DropdownMenuSubTrigger
				onClick={(event) => {
					stop(event);
					openWithApp(location, defaultApp?.path);
				}}
			>
				<ExternalLinkIcon className="size-4" aria-hidden />
				{defaultApp
					? t("storageBrowser.openWith", "Open with {{app}}", {
							app: defaultApp.name,
						})
					: t("storageBrowser.openFile", "Open file")}
			</DropdownMenuSubTrigger>
			<DropdownMenuSubContent>
				{!loaded && (
					<DropdownMenuItem disabled>
						{t("storageBrowser.loadingApps", "Loading apps…")}
					</DropdownMenuItem>
				)}
				{loaded && apps.length === 0 && (
					<DropdownMenuItem disabled>
						{t("storageBrowser.noApps", "No apps found")}
					</DropdownMenuItem>
				)}
				{apps.map((app) => (
					<DropdownMenuItem
						key={app.path}
						onClick={(event) => {
							stop(event);
							openWithApp(location, app.path);
						}}
					>
						{app.name}
						{app.is_default && (
							<Badge
								variant="secondary"
								className="ml-2 h-4 px-1 py-0 text-[10px]"
							>
								{t("storageBrowser.defaultApp", "Default")}
							</Badge>
						)}
					</DropdownMenuItem>
				))}
			</DropdownMenuSubContent>
		</DropdownMenuSub>
	);
}
