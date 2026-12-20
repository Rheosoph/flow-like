"use client";
import {
	DndContext,
	type DragEndEvent,
	KeyboardSensor,
	PointerSensor,
	closestCenter,
	useSensor,
	useSensors,
} from "@dnd-kit/core";
import {
	SortableContext,
	sortableKeyboardCoordinates,
	useSortable,
	verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { useTranslation } from "@flow-like/locales";
import { createId } from "@paralleldrive/cuid2";
import type Dexie from "dexie";
import type { EntityTable } from "dexie";
import { motion } from "framer-motion";
import {
	Bookmark,
	Cable,
	Database,
	FolderClosed,
	GripVertical,
	type LucideIcon,
	Pin,
	PinOff,
	Workflow,
} from "lucide-react";
import {
	type ComponentType,
	type ReactNode,
	useCallback,
	useState,
} from "react";
import { isScriptNavigationUrl } from "../lib/navigation-url";
import { AnimatedNewProjectIcon } from "./animated-icons/animated-plus";
import { SidebarRowMenu } from "./app-shell/sidebar-row-menu";
import type { MenuItems } from "./bots-tab/row-menu";
import { CreateFlowDialog } from "./create-flow-dialog";
import { Avatar, AvatarFallback, AvatarImage } from "./ui/avatar";
import { Button } from "./ui/button";
import {
	SidebarGroup,
	SidebarGroupAction,
	SidebarGroupLabel,
	SidebarMenu,
	SidebarMenuButton,
	SidebarMenuItem,
	useSidebar,
} from "./ui/sidebar";

const MotionSidebarMenuButton = motion.create(SidebarMenuButton);

const iconVariants = {
	initial: { scale: 1, rotate: 0 },
	hover: {
		scale: 1.1,
		rotate: 5,
		transition: { type: "spring", stiffness: 400, damping: 10 },
	},
};

export interface IShortcut {
	id: string;
	profileId: string;
	label: string;
	path: string;
	appId?: string;
	icon?: string;
	order: number;
	createdAt: string;
}

interface PredefinedShortcut {
	id: string;
	label: string;
	icon: LucideIcon | ComponentType<{ className?: string }>;
	action: () => void;
}

function getAppMetadataAppId(appData: unknown): string | undefined {
	if (Array.isArray(appData)) return getAppMetadataAppId(appData[0]);
	if (typeof appData !== "object" || appData === null || !("id" in appData)) {
		return undefined;
	}

	const id = (appData as { id?: unknown }).id;
	return typeof id === "string" ? id : undefined;
}

interface ShortcutsProps<TBackend, TAppMetadata> {
	// Database
	db: Dexie & { shortcuts: EntityTable<IShortcut, "id"> };
	shortcuts: IShortcut[] | undefined;
	currentProfileId: string | undefined;

	// Navigation
	pathname: string;
	search?: string;
	onNavigate: (path: string) => void;

	// Backend integration
	backend: TBackend;
	appMetadata: TAppMetadata[] | undefined;
	getAppMetadataById: (
		appId: string,
		metadata: TAppMetadata[],
	) => { name?: string; icon?: string } | null;
	getBoardsByAppId: (
		backend: TBackend,
		appId: string,
	) => Promise<Array<{ id: string }>>;

	// Toast notifications
	toast: {
		success: (message: string) => void;
		error: (message: string) => void;
	};

	// Start Coding feature
	auth?: {
		isAuthenticated?: boolean;
	};
	onCreateProject?: (projectName: string, isOnline: boolean) => Promise<void>;
	onShortcutsChanged?: (
		profileId: string,
		shortcuts: IShortcut[],
	) => Promise<void>;

	/** The group's heading; "Shortcuts" by default. */
	label?: string;
	/** Rows above the shortcuts in the same group, such as pinned bots and apps. */
	leading?: ReactNode;
	/** How many rows `leading` draws. */
	leadingCount?: number;
	/** Shown while the group has no rows at all. */
	emptyHint?: ReactNode;
}

export function Shortcuts<TBackend, TAppMetadata>({
	db,
	shortcuts,
	currentProfileId,
	pathname,
	search = "",
	onNavigate,
	backend,
	appMetadata,
	getAppMetadataById,
	getBoardsByAppId,
	toast,
	auth,
	onCreateProject,
	onShortcutsChanged,
	label,
	leading,
	leadingCount = 0,
	emptyHint,
}: ShortcutsProps<TBackend, TAppMetadata>) {
	const { t } = useTranslation("common");
	const { t: nav } = useTranslation("nav");
	const { state: sidebarState } = useSidebar();
	const [startCodingOpen, setStartCodingOpen] = useState(false);

	const syncShortcuts = useCallback(async () => {
		if (!currentProfileId || !onShortcutsChanged) return;

		try {
			const nextShortcuts = await db.shortcuts
				.where("profileId")
				.equals(currentProfileId)
				.sortBy("order");
			await onShortcutsChanged(currentProfileId, nextShortcuts);
		} catch (error) {
			console.warn("Failed to sync shortcuts:", error);
		}
	}, [currentProfileId, db, onShortcutsChanged]);

	// Helper to get page type from path
	const getPageType = (
		path: string,
	): { type: string; icon: LucideIcon } | null => {
		if (path.includes("/flow") || path.includes("/library/config/flows")) {
			return { type: "workflow", icon: Workflow };
		}
		if (path.includes("/library/config/events")) {
			return { type: "event", icon: Cable };
		}
		if (path.includes("/library/config/explore")) {
			return { type: "data", icon: Database };
		}
		if (path.includes("/library/config/storage")) {
			return { type: "storage", icon: FolderClosed };
		}
		return null;
	};

	// Helper to get app metadata by ID
	const getAppMetadata = useCallback(
		(appId: string) => {
			if (!appMetadata) return null;
			return getAppMetadataById(appId, appMetadata);
		},
		[appMetadata, getAppMetadataById],
	);

	const handleAddCurrentLocation = useCallback(async () => {
		if (!currentProfileId) {
			toast.error("No profile selected");
			return;
		}

		const fullPath =
			typeof window !== "undefined"
				? window.location.pathname + window.location.search
				: pathname;

		// Extract appId from URL patterns. On /flow, id is a board id, not an app id.
		let appId: string | null = null;
		const queryString = fullPath.split("?")[1] ?? "";
		const searchParams = new URLSearchParams(queryString);
		const appParam = searchParams.get("app");
		const idParam = searchParams.get("id");
		appId = appParam || (pathname === "/flow" ? null : idParam);

		// If no app ID found, check if this is a flow page and find the app by board ID
		if (!appId && pathname === "/flow" && appMetadata) {
			const boardId = idParam;

			if (boardId) {
				// Search through all apps to find which one contains this board
				for (const appData of appMetadata) {
					try {
						const candidateAppId = getAppMetadataAppId(appData);
						if (!candidateAppId) continue;

						const boards = await getBoardsByAppId(backend, candidateAppId);
						if (boards?.some((board) => board.id === boardId)) {
							appId = candidateAppId;
							break;
						}
					} catch (error) {
						console.error("Failed to fetch boards for app:", error);
					}
				}
			}
		}

		// Try to get app metadata for better label
		const metadata = appId ? getAppMetadata(appId) : null;

		const pathParts = pathname.split("/").filter(Boolean);
		const fallbackLabel = pathParts[pathParts.length - 1] || "Home";
		const label =
			metadata?.name ||
			fallbackLabel.charAt(0).toUpperCase() + fallbackLabel.slice(1);

		const shortcut: IShortcut = {
			id: createId(),
			profileId: currentProfileId,
			label,
			path: fullPath,
			appId: appId || undefined,
			order: (shortcuts?.length || 0) + 1,
			createdAt: new Date().toISOString(),
		};

		try {
			const existingShortcut = shortcuts?.find(
				(shortcut) =>
					shortcut.profileId === currentProfileId && shortcut.path === fullPath,
			);
			if (existingShortcut) {
				await db.shortcuts.update(existingShortcut.id, {
					label,
					appId: appId || undefined,
				});
				await syncShortcuts();
				toast.success("Shortcut updated");
			} else {
				await db.shortcuts.add(shortcut);
				await syncShortcuts();
				toast.success("Shortcut added");
			}
		} catch (error) {
			console.error("Failed to add shortcut:", error);
			toast.error("Failed to add shortcut");
		}
	}, [
		currentProfileId,
		pathname,
		shortcuts,
		getAppMetadata,
		appMetadata,
		backend,
		getBoardsByAppId,
		db,
		syncShortcuts,
		toast,
	]);

	const predefinedShortcuts: PredefinedShortcut[] = onCreateProject
		? [
				{
					id: "start-coding",
					label: t("createFlow", "Create Flow"),
					icon: AnimatedNewProjectIcon,
					action: () => {
						setStartCodingOpen(true);
					},
				},
			]
		: [];

	// Handle drag end for shortcuts reordering
	const sensors = useSensors(
		useSensor(PointerSensor, {
			activationConstraint: {
				distance: 8,
			},
		}),
		useSensor(KeyboardSensor, {
			coordinateGetter: sortableKeyboardCoordinates,
		}),
	);

	const handleDragEnd = useCallback(
		async (event: DragEndEvent) => {
			const { active, over } = event;

			if (!over || active.id === over.id || !shortcuts) {
				return;
			}

			const oldIndex = shortcuts.findIndex((s) => s.id === active.id);
			const newIndex = shortcuts.findIndex((s) => s.id === over.id);

			if (oldIndex === -1 || newIndex === -1) {
				return;
			}

			// Reorder the shortcuts
			const reordered = [...shortcuts];
			const [moved] = reordered.splice(oldIndex, 1);
			reordered.splice(newIndex, 0, moved);

			// Update order values
			const updates = reordered.map((shortcut, index) => ({
				...shortcut,
				order: index,
			}));

			// Update in database
			try {
				await db.transaction("rw", db.shortcuts, async () => {
					for (const update of updates) {
						await db.shortcuts.update(update.id, { order: update.order });
					}
				});
				await syncShortcuts();
				toast.success("Shortcuts reordered");
			} catch (error) {
				console.error("Failed to reorder shortcuts:", error);
				toast.error("Failed to reorder shortcuts");
			}
		},
		[shortcuts, db, syncShortcuts, toast],
	);

	const hasRows =
		predefinedShortcuts.length > 0 ||
		leadingCount > 0 ||
		(shortcuts?.length ?? 0) > 0;
	if (!hasRows && !emptyHint && !currentProfileId) {
		return null;
	}
	const pinPageLabel = nav("shell.pinPage", "Pin this page");

	return (
		<>
			<SidebarGroup className="group/pinned py-1">
				<SidebarGroupLabel className="text-xs">
					{label ?? t("shortcuts", "Shortcuts")}
				</SidebarGroupLabel>
				<SidebarGroupAction
					onClick={handleAddCurrentLocation}
					aria-label={pinPageLabel}
					title={pinPageLabel}
					className="top-2.5 text-sidebar-foreground/60 transition-opacity md:opacity-0 md:group-hover/pinned:opacity-100 md:focus-visible:opacity-100"
				>
					<Pin />
				</SidebarGroupAction>
				<SidebarMenu className="gap-0.5">
					{predefinedShortcuts.map((shortcut) => (
						<SidebarMenuItem key={shortcut.id}>
							<MotionSidebarMenuButton
								onClick={shortcut.action}
								tooltip={shortcut.label}
								initial="initial"
								whileHover="hover"
							>
								<motion.div variants={iconVariants}>
									<shortcut.icon className="size-4" />
								</motion.div>
								<span>{shortcut.label}</span>
							</MotionSidebarMenuButton>
						</SidebarMenuItem>
					))}

					{leading}

					<DndContext
						sensors={sensors}
						collisionDetection={closestCenter}
						onDragEnd={handleDragEnd}
					>
						<SortableContext
							items={shortcuts?.map((s) => s.id) ?? []}
							strategy={verticalListSortingStrategy}
						>
							{shortcuts?.map((shortcut) => (
								<SortableShortcutItem
									key={shortcut.id}
									shortcut={shortcut}
									pathname={pathname}
									search={search}
									onNavigate={onNavigate}
									sidebarState={sidebarState}
									db={db}
									toast={toast}
									getAppMetadata={getAppMetadata}
									getPageType={getPageType}
									onShortcutDeleted={syncShortcuts}
								/>
							))}
						</SortableContext>
					</DndContext>
				</SidebarMenu>
				{!hasRows && emptyHint}
			</SidebarGroup>

			{onCreateProject && (
				<CreateFlowDialog
					open={startCodingOpen}
					onOpenChange={setStartCodingOpen}
					onCreateProject={onCreateProject}
					isAuthenticated={auth?.isAuthenticated}
					defaultOnline={auth?.isAuthenticated}
					toast={toast}
				/>
			)}
		</>
	);
}

interface SortableShortcutItemProps {
	shortcut: IShortcut;
	pathname: string;
	search: string;
	onNavigate: (path: string) => void;
	sidebarState: "expanded" | "collapsed";
	db: Dexie & { shortcuts: EntityTable<IShortcut, "id"> };
	toast: {
		success: (message: string) => void;
		error: (message: string) => void;
	};
	getAppMetadata: (appId: string) => { name?: string; icon?: string } | null;
	getPageType: (path: string) => { type: string; icon: LucideIcon } | null;
	onShortcutDeleted?: () => Promise<void>;
}

function SortableShortcutItem({
	shortcut,
	pathname,
	search,
	onNavigate,
	sidebarState,
	db,
	toast,
	getAppMetadata,
	getPageType,
	onShortcutDeleted,
}: SortableShortcutItemProps) {
	const { t } = useTranslation("common");
	const { t: nav } = useTranslation("nav");
	const {
		attributes,
		listeners,
		setNodeRef,
		setActivatorNodeRef,
		transform,
		transition,
		isDragging,
	} = useSortable({
		id: shortcut.id,
	});

	const style: React.CSSProperties = {
		transform: transform ? CSS.Transform.toString(transform) : undefined,
		transition,
		opacity: isDragging ? 0.5 : 1,
	};

	const metadata = shortcut.appId ? getAppMetadata(shortcut.appId) : null;
	const pageType = getPageType(shortcut.path);
	const PageIcon = pageType?.icon;
	const [shortcutPathname, shortcutSearch = ""] = shortcut.path.split("?");
	const currentParams = new URLSearchParams(search);
	const shortcutParams = new URLSearchParams(shortcutSearch);
	const isActive =
		pathname === shortcutPathname &&
		Array.from(shortcutParams).every(
			([key, value]) => currentParams.get(key) === value,
		);
	const unpinLabel = nav("shell.unpin", "Unpin {{name}}", {
		name: shortcut.label,
	});
	const removeShortcut = async () => {
		try {
			await db.shortcuts.delete(shortcut.id);
			await onShortcutDeleted?.();
			toast.success("Shortcut removed");
		} catch (error) {
			console.error("Failed to delete shortcut:", error);
			toast.error("Failed to remove shortcut");
		}
	};
	const menuItems: MenuItems = (kit) => (
		<kit.Item onSelect={() => void removeShortcut()}>
			<PinOff />
			{unpinLabel}
		</kit.Item>
	);

	return (
		<SidebarMenuItem ref={setNodeRef} style={style}>
			<div className="group/shortcut relative w-full">
				<SidebarRowMenu items={menuItems}>
					<MotionSidebarMenuButton
						asChild
						className="h-9 group-data-[collapsible=icon]:justify-center group-data-[collapsible=icon]:p-1! data-[expanded=true]:pr-20 md:data-[expanded=true]:pr-16"
						data-expanded={sidebarState === "expanded"}
						tooltip={shortcut.label}
						isActive={isActive}
					>
						<motion.a
							href={
								isScriptNavigationUrl(shortcut.path) ? undefined : shortcut.path
							}
							aria-current={isActive ? "page" : undefined}
							onClick={(event) => {
								if (
									event.defaultPrevented ||
									event.button !== 0 ||
									event.metaKey ||
									event.ctrlKey ||
									event.shiftKey ||
									event.altKey
								) {
									return;
								}
								event.preventDefault();
								if (!isScriptNavigationUrl(shortcut.path))
									onNavigate(shortcut.path);
							}}
							initial="initial"
							whileHover="hover"
						>
							{metadata ? (
								<motion.div
									variants={iconVariants}
									className="relative shrink-0"
								>
									<Avatar className="size-5 rounded-md border border-sidebar-border/70">
										<AvatarImage
											src={metadata.icon ?? "/app-logo.webp"}
											alt={metadata.name ?? "App"}
											className="object-cover rounded-md"
										/>
										<AvatarFallback className="text-[9px] rounded-md">
											{(metadata.name ?? "A").substring(0, 2).toUpperCase()}
										</AvatarFallback>
									</Avatar>
									{PageIcon && (
										<div className="absolute -bottom-1 -right-1 rounded border border-sidebar-border/70 bg-sidebar p-0.5 group-data-[collapsible=icon]:hidden">
											<PageIcon className="h-2.5 w-2.5 text-muted-foreground" />
										</div>
									)}
								</motion.div>
							) : (
								<motion.div
									variants={iconVariants}
									className="flex size-5 shrink-0 items-center justify-center rounded-md bg-sidebar-accent/70 text-sidebar-foreground/60"
								>
									{PageIcon ? (
										<PageIcon className="size-3.5" />
									) : (
										<Bookmark className="size-3.5" />
									)}
								</motion.div>
							)}
							<span className="group-data-[collapsible=icon]:hidden">
								{shortcut.label}
							</span>
						</motion.a>
					</MotionSidebarMenuButton>
				</SidebarRowMenu>
				{sidebarState === "expanded" && (
					<div className="absolute inset-y-0 right-1 flex items-center gap-0.5 opacity-100 transition-opacity md:opacity-0 md:group-hover/shortcut:opacity-100 md:group-focus-within/shortcut:opacity-100">
						<Button
							ref={setActivatorNodeRef}
							type="button"
							variant="ghost"
							size="icon"
							{...attributes}
							{...listeners}
							aria-label={t("reorderShortcut", "Reorder {{label}}", {
								label: shortcut.label,
							})}
							className="size-8 touch-none cursor-grab rounded-md text-muted-foreground hover:text-foreground active:cursor-grabbing md:size-6"
						>
							<GripVertical className="size-3.5" />
						</Button>
						<Button
							type="button"
							variant="ghost"
							size="icon"
							aria-label={unpinLabel}
							title={unpinLabel}
							className="size-8 rounded-md text-primary hover:text-primary md:size-6"
							onClick={(e) => {
								e.preventDefault();
								e.stopPropagation();
								void removeShortcut();
							}}
						>
							<Pin className="size-3.5 fill-current" />
						</Button>
					</div>
				)}
			</div>
		</SidebarMenuItem>
	);
}
