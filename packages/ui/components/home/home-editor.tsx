"use client";

import {
	DndContext,
	type DragEndEvent,
	type DragMoveEvent,
	DragOverlay,
	type DragStartEvent,
	type KeyboardCoordinateGetter,
	KeyboardSensor,
	MeasuringStrategy,
	type Modifier,
	PointerSensor,
	closestCenter,
	pointerWithin,
	useDraggable,
	useDroppable,
	useSensor,
	useSensors,
} from "@dnd-kit/core";
import {
	SortableContext,
	rectSortingStrategy,
	useSortable,
} from "@dnd-kit/sortable";
import { useTranslation } from "@flow-like/locales";
import {
	ArrowDown,
	ArrowLeft,
	ArrowUp,
	Check,
	Code2,
	Copy,
	GripVertical,
	Loader2,
	Maximize2,
	Monitor,
	MoreHorizontal,
	Pencil,
	Plus,
	Redo2,
	RotateCcw,
	Search,
	Settings2,
	Smartphone,
	Sparkles,
	Tablet,
	Trash2,
	Undo2,
	X,
} from "lucide-react";
import {
	type CSSProperties,
	Component,
	type ReactNode,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { createPortal } from "react-dom";
import { toast } from "sonner";
import { useRuntimeTailwindRef } from "../../lib/use-runtime-tailwind";
import { cn } from "../../lib/utils";
import {
	type AssistantHomeLayoutSource,
	type AssistantHomeSnapshot,
	type AssistantHomeStageGuard,
	type AssistantHomeStageResult,
	useAssistantSurface,
} from "../../state/assistant-surface";
import { ScopedCustomCss } from "../scoped-custom-css";
import {
	AlertDialog,
	AlertDialogAction,
	AlertDialogCancel,
	AlertDialogContent,
	AlertDialogDescription,
	AlertDialogFooter,
	AlertDialogHeader,
	AlertDialogTitle,
} from "../ui/alert-dialog";
import { Button } from "../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuRadioGroup,
	DropdownMenuRadioItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import { MonacoCodeEditor } from "../ui/monaco-code-editor";
import { Sheet, SheetContent, SheetDescription, SheetTitle } from "../ui/sheet";
import { Textarea } from "../ui/textarea";
import {
	HOME_WIDGET_PRESETS,
	createDefaultHomeLayout,
	createHomeWidget,
	getHomeWidgetPreset,
} from "./catalog";
import { HomeDataWidget } from "./data-widget";
import { HomeDataWidgetSettings } from "./data-widget-settings";
import {
	HOME_ACCENTS as ACCENTS,
	HOME_PLACEHOLDER_CLASS_LIST,
	homeAppearanceStyle,
	homeWidgetCssScope,
	homeWidgetFrameClassName,
	localizeHomeWidgetKeyframes,
} from "./home-appearance";
import {
	type HomeDragPoint,
	homeInsertionIndex,
	insertHomeWidget,
} from "./home-drag";
import { type HomeDraftSession, HomeDraftStore } from "./home-editor-drafts";
import { HomeJsonEditor } from "./home-json-editor";
import {
	HOME_GRID_GAP,
	HOME_ROW_HEIGHT,
	MAX_HOME_LAYOUT_BYTES,
	MAX_HOME_WIDGETS,
	MAX_HOME_WIDGET_CLASS_NAME_BYTES,
	MAX_HOME_WIDGET_CSS_BYTES,
	homeLayoutByteLength,
	homeWidgetAutoHeight,
	homeWidgetHeight,
	homeWidgetSpan,
	minimumHomeWidgetRows,
	moveHomeWidget,
	normalizeHomeWidgetClassName,
	normalizeHomeWidgetCss,
	responsiveHomeColumns,
} from "./home-layout";
import {
	homeLayoutFingerprint,
	homeLayoutPersistenceError,
	homeLayoutsEqual,
	parseHomeLayoutJson,
} from "./home-layout-json";
import { HomeWidgetContent } from "./home-widget-content";
import { HomeWidgetIcon } from "./home-widget-icon";
import { HomeWidgetSettings } from "./home-widget-settings";
import type {
	HomeWidgetCategory,
	HomeWidgetPreset,
	IHomeLayout,
	IHomeWidget,
} from "./types";

const CATEGORIES: { id: HomeWidgetCategory | "all"; name: string }[] = [
	{ id: "all", name: "All widgets" },
	{ id: "apps", name: "Apps" },
	{ id: "data", name: "Data" },
	{ id: "content", name: "Content" },
	{ id: "activity", name: "Activity" },
	{ id: "assistant", name: "Bots" },
];

// Drafts survive reloads and profile changes in this browser tab.
const homeDrafts = new HomeDraftStore();

export interface HomeEditorProps {
	draftKey?: string;
	draftRevision?: string | null;
	saveBlocked?: string;
	profileId?: string;
	profileName?: string;
	profileDescription?: string;
	profileInterests?: string[];
	profileTags?: string[];
	layoutSource?: AssistantHomeLayoutSource;
	layout: IHomeLayout;
	onSave: (layout: IHomeLayout) => Promise<void>;
	onReset: () => Promise<void>;
	defaultLayout: IHomeLayout;
	sourceLabel?: string;
	admin?: boolean;
	disabled?: boolean;
	toolbar?: ReactNode;
	onEditingChange?: (
		editing: boolean,
		session?: { baseRevision: string | null | undefined },
	) => void;
}

export function HomeEditor({
	draftKey,
	draftRevision,
	saveBlocked,
	profileId,
	profileName = "",
	profileDescription,
	profileInterests = [],
	profileTags = [],
	layoutSource = "personal",
	layout,
	onSave,
	onReset,
	defaultLayout,
	sourceLabel = "Default layout",
	admin = false,
	disabled = false,
	toolbar,
	onEditingChange,
}: HomeEditorProps) {
	const requestOpenAssistant = useAssistantSurface(
		(state) => state.requestOpenAssistant,
	);
	const [editing, setEditing] = useState(false);
	const [hasDraft, setHasDraft] = useState(() =>
		Boolean(homeDrafts.get(draftKey)),
	);
	const [draft, setDraft] = useState(layout);
	const [runtimeLayout, setRuntimeLayout] = useState(layout);
	const [runtimeSaving, setRuntimeSaving] = useState(false);
	const runtimeSavingRef = useRef(false);
	const [past, setPast] = useState<{ layout: IHomeLayout; reset: boolean }[]>(
		[],
	);
	const [future, setFuture] = useState<
		{ layout: IHomeLayout; reset: boolean }[]
	>([]);
	const [selectedId, setSelectedId] = useState<string | null>(null);
	const [panel, setPanel] = useState<"catalog" | "settings" | null>(null);
	const [saving, setSaving] = useState(false);
	const [confirm, setConfirm] = useState<"reset" | "discard" | null>(null);
	const [jsonOpen, setJsonOpen] = useState(false);
	const layoutOptionsRef = useRef<HTMLButtonElement>(null);
	const controlsRef = useRef<HTMLDivElement>(null);
	const [controlsNear, setControlsNear] = useState(false);
	const [optionsOpen, setOptionsOpen] = useState(false);
	const [preview, setPreview] = useState<"desktop" | "tablet" | "phone">(
		"desktop",
	);
	const [resetPending, setResetPending] = useState(false);
	const [dirty, setDirty] = useState(false);
	const [announcement, setAnnouncement] = useState("");
	const editingRef = useRef(editing);
	const dirtyRef = useRef(dirty);
	const savingRef = useRef(saving);
	const resetPendingRef = useRef(resetPending);
	const jsonOpenRef = useRef(jsonOpen);
	const confirmRef = useRef(confirm);
	const draftRef = useRef(draft);
	const runtimeLayoutRef = useRef(runtimeLayout);
	const baseLayoutRef = useRef(structuredClone(layout));
	const baseFingerprintRef = useRef(homeLayoutFingerprint(layout));
	const baseRevisionRef = useRef(draftRevision);
	const draftRevisionRef = useRef(draftRevision);
	const draftSessionRef = useRef<HomeDraftSession | null>(null);
	const defaultLayoutRef = useRef(defaultLayout);
	const profileMetadataRef = useRef({
		profileId,
		profileName,
		profileDescription,
		profileInterests,
		profileTags,
		layoutSource,
	});
	editingRef.current = editing;
	dirtyRef.current = dirty;
	savingRef.current = saving;
	resetPendingRef.current = resetPending;
	jsonOpenRef.current = jsonOpen;
	confirmRef.current = confirm;
	draftRef.current = draft;
	runtimeLayoutRef.current = runtimeLayout;
	defaultLayoutRef.current = defaultLayout;
	draftRevisionRef.current = draftRevision;
	profileMetadataRef.current = {
		profileId,
		profileName,
		profileDescription,
		profileInterests,
		profileTags,
		layoutSource,
	};
	const editorRef = useRef<HTMLDivElement>(null);
	const pointer = useRef<HomeDragPoint | null>(null);
	const lastPlacement = useRef<{ x: number; y: number; scroll: number } | null>(
		null,
	);
	const [drag, setDrag] = useState<{
		widget: IHomeWidget;
		preset: boolean;
		widgets: IHomeWidget[];
		inside: boolean;
		snapshot: HTMLElement | null;
		width: number;
		height: number;
	} | null>(null);
	const dragRef = useRef(drag);
	const setDragState = useCallback((value: typeof drag) => {
		dragRef.current = value;
		setDrag(value);
	}, []);
	useLayoutEffect(() => {
		if (!drag?.preset || !drag.inside) return;
		const element = [
			...(editorRef.current?.querySelectorAll<HTMLElement>(
				"[data-home-widget]",
			) ?? []),
		].find((node) => node.dataset.homeWidget === drag.widget.id);
		if (!element) return;
		const refresh = () => {
			const currentDrag = dragRef.current;
			if (!currentDrag || currentDrag.widget.id !== drag.widget.id) return;
			const box = element.getBoundingClientRect();
			if (
				currentDrag.snapshot &&
				Math.abs(currentDrag.width - box.width) < 1 &&
				Math.abs(currentDrag.height - box.height) < 1
			)
				return;
			setDragState({
				...currentDrag,
				snapshot: cloneWidgetPreview(element),
				width: box.width,
				height: box.height,
			});
		};
		const observer = new ResizeObserver(refresh);
		observer.observe(element);
		refresh();
		return () => observer.disconnect();
	}, [drag?.widget.id, drag?.preset, drag?.inside, setDragState]);
	const editingChangeRef = useRef(onEditingChange);
	const current = editing ? draft : runtimeLayout;
	const selected = current.widgets.find((widget) => widget.id === selectedId);
	const keyboardCoordinates: KeyboardCoordinateGetter = (
		event,
		{ currentCoordinates },
	) => {
		if (
			!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.code)
		)
			return;
		const currentDrag = dragRef.current;
		if (!currentDrag) return;
		event.preventDefault();
		const direction =
			event.code === "ArrowLeft" || event.code === "ArrowUp" ? -1 : 1;
		const currentIndex = currentDrag.widgets.findIndex(
			(item) => item.id === currentDrag.widget.id,
		);
		const index = Math.max(
			0,
			Math.min(
				currentDrag.widgets.length - (currentIndex >= 0 ? 1 : 0),
				currentIndex < 0 ? 0 : currentIndex + direction,
			),
		);
		const widgets = insertHomeWidget(
			currentDrag.widgets,
			currentDrag.widget,
			index,
		);
		setDragState({ ...currentDrag, widgets, inside: true });
		setAnnouncement(
			`${currentDrag.widget.title ?? "Widget"}, position ${index + 1} of ${widgets.length}`,
		);
		requestAnimationFrame(() =>
			editorRef.current
				?.querySelector("[data-home-placeholder]")
				?.scrollIntoView({ block: "nearest", inline: "nearest" }),
		);
		return {
			x: currentCoordinates.x,
			y: currentCoordinates.y + direction * 24,
		};
	};
	const sensors = useSensors(
		useSensor(PointerSensor, { activationConstraint: { distance: 8 } }),
		useSensor(KeyboardSensor, {
			coordinateGetter: keyboardCoordinates,
		}),
	);

	useEffect(() => {
		if (!editing) setHasDraft(Boolean(homeDrafts.get(draftKey)));
	}, [draftKey, editing]);
	useEffect(() => {
		if (!editing) {
			setDraft(layout);
			draftRef.current = layout;
		}
		if (!editing && !runtimeSaving) {
			setRuntimeLayout(layout);
			runtimeLayoutRef.current = layout;
			baseLayoutRef.current = structuredClone(layout);
			baseFingerprintRef.current = homeLayoutFingerprint(layout);
		}
	}, [layout, editing, runtimeSaving]);
	useEffect(() => {
		editingChangeRef.current = onEditingChange;
	}, [onEditingChange]);
	useEffect(() => {
		editingChangeRef.current?.(
			editing,
			editing ? { baseRevision: baseRevisionRef.current } : undefined,
		);
	}, [editing]);
	useEffect(() => () => homeDrafts.releaseEmpty(draftSessionRef.current), []);
	useEffect(() => {
		if (!editing || !dirty) return;
		const protect = (event: BeforeUnloadEvent) => {
			event.preventDefault();
			event.returnValue = "";
		};
		window.addEventListener("beforeunload", protect);
		return () => window.removeEventListener("beforeunload", protect);
	}, [editing, dirty]);

	useEffect(() => {
		if (!editing || !dirty) return;
		homeDrafts.set(draftSessionRef.current, {
			layout: draft,
			reset: resetPending,
			baseLayout: baseLayoutRef.current,
			baseRevision: baseRevisionRef.current,
		});
		setHasDraft(true);
	}, [editing, dirty, draft, resetPending]);

	const change = useCallback(
		(next: IHomeLayout | ((value: IHomeLayout) => IHomeLayout)) => {
			if (saving) return;
			const value = typeof next === "function" ? next(draft) : next;
			if (value === draft) return;
			setPast((history) => [
				...history.slice(-49),
				{ layout: draft, reset: resetPending },
			]);
			setFuture([]);
			setDirty(true);
			dirtyRef.current = true;
			setResetPending(false);
			resetPendingRef.current = false;
			setDraft(value);
			draftRef.current = value;
		},
		[draft, resetPending, saving],
	);
	const update = useCallback(
		(id: string, values: Partial<IHomeWidget>) =>
			change((page) => ({
				...page,
				widgets: page.widgets.map((widget) => {
					if (widget.id !== id) return widget;
					const updated = { ...widget, ...values };
					return {
						...updated,
						size: {
							...updated.size,
							rows: Math.max(updated.size.rows, minimumHomeWidgetRows(updated)),
						},
					};
				}),
			})),
		[change],
	);
	const undo = useCallback(() => {
		if (
			!past.length ||
			saving ||
			dragRef.current ||
			editorRef.current?.querySelector("[data-home-resizing]")
		)
			return;
		const previous = past[past.length - 1];
		setFuture((history) => [
			{ layout: draft, reset: resetPending },
			...history,
		]);
		setDraft(previous.layout);
		draftRef.current = previous.layout;
		setResetPending(previous.reset);
		resetPendingRef.current = previous.reset;
		setPast((history) => history.slice(0, -1));
		setDirty(true);
		dirtyRef.current = true;
	}, [past, draft, resetPending, saving]);
	const redo = useCallback(() => {
		if (
			!future.length ||
			saving ||
			dragRef.current ||
			editorRef.current?.querySelector("[data-home-resizing]")
		)
			return;
		const next = future[0];
		setPast((history) => [...history, { layout: draft, reset: resetPending }]);
		setDraft(next.layout);
		draftRef.current = next.layout;
		setResetPending(next.reset);
		resetPendingRef.current = next.reset;
		setFuture((history) => history.slice(1));
		setDirty(true);
		dirtyRef.current = true;
	}, [future, draft, resetPending, saving]);
	const finishEditing = useCallback((session = draftSessionRef.current) => {
		homeDrafts.discard(session);
		if (session !== draftSessionRef.current) return;
		draftSessionRef.current = null;
		setHasDraft(false);
		setEditing(false);
		editingRef.current = false;
		setDrag(null);
		dragRef.current = null;
		pointer.current = null;
		setPanel(null);
		setJsonOpen(false);
		setSelectedId(null);
		setPast([]);
		setFuture([]);
		setDirty(false);
		dirtyRef.current = false;
		setResetPending(false);
		resetPendingRef.current = false;
		baseLayoutRef.current = structuredClone(runtimeLayoutRef.current);
		baseFingerprintRef.current = homeLayoutFingerprint(
			runtimeLayoutRef.current,
		);
		setPreview("desktop");
	}, []);
	const save = useCallback(async () => {
		if (
			dragRef.current ||
			editorRef.current?.querySelector("[data-home-resizing]")
		)
			return;
		if (saving || disabled || !editingRef.current) return;
		if (saveBlocked) {
			toast.error(saveBlocked);
			return;
		}
		if (homeLayoutByteLength(draft) > MAX_HOME_LAYOUT_BYTES) {
			toast.error(
				"This layout is too large. Shorten its content before saving.",
			);
			return;
		}
		const persistenceError = resetPending
			? null
			: homeLayoutPersistenceError(draft);
		if (persistenceError) {
			toast.error(persistenceError);
			return;
		}
		setSaving(true);
		savingRef.current = true;
		const session = draftSessionRef.current;
		try {
			if (resetPending) await onReset();
			else await onSave(draft);
			const persisted = structuredClone(
				resetPending ? defaultLayoutRef.current : draft,
			);
			setRuntimeLayout(persisted);
			runtimeLayoutRef.current = persisted;
			finishEditing(session);
			toast.success(
				admin
					? "Default home published"
					: resetPending
						? "Following the latest default"
						: "Your home is saved",
			);
		} catch (error) {
			toast.error(
				error instanceof Error
					? error.message
					: "Could not save your home. Your changes are still here.",
			);
		} finally {
			setSaving(false);
			savingRef.current = false;
		}
	}, [
		saving,
		disabled,
		saveBlocked,
		draft,
		resetPending,
		onReset,
		onSave,
		finishEditing,
		admin,
	]);
	useEffect(() => {
		if (!editing) return;
		const keyboard = (event: KeyboardEvent) => {
			if (jsonOpen) return;
			if (saving) return;
			const target = event.target as HTMLElement;
			const input = target.closest("input, textarea, [contenteditable=true]");
			if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
				event.preventDefault();
				void save();
			}
			if (
				!input &&
				(event.metaKey || event.ctrlKey) &&
				event.key.toLowerCase() === "z"
			) {
				event.preventDefault();
				event.shiftKey ? redo() : undo();
			}
			if (event.key === "Escape" && panel && !dragRef.current) setPanel(null);
		};
		window.addEventListener("keydown", keyboard);
		return () => window.removeEventListener("keydown", keyboard);
	}, [editing, saving, undo, redo, save, panel, jsonOpen]);
	const saveRuntimeConfig = async (
		widget: IHomeWidget,
		config: Record<string, unknown>,
	) => {
		if (admin || runtimeSavingRef.current) return;
		runtimeSavingRef.current = true;
		const previous = runtimeLayout;
		const next = {
			...previous,
			widgets: previous.widgets.map((item) =>
				item.id === widget.id ? { ...item, config } : item,
			),
		};
		setRuntimeLayout(next);
		runtimeLayoutRef.current = next;
		setRuntimeSaving(true);
		try {
			await onSave(next);
		} catch {
			setRuntimeLayout(previous);
			runtimeLayoutRef.current = previous;
			toast.error("Could not save this change. Try again.");
		} finally {
			runtimeSavingRef.current = false;
			setRuntimeSaving(false);
		}
	};
	const begin = () => {
		if (disabled || runtimeSavingRef.current) return;
		const restored = homeDrafts.get(draftKey);
		draftSessionRef.current = homeDrafts.claim(draftKey);
		const base = structuredClone(
			restored?.baseLayout ?? runtimeLayoutRef.current,
		);
		const initial = structuredClone(restored?.layout ?? base);
		baseLayoutRef.current = base;
		baseFingerprintRef.current = homeLayoutFingerprint(base);
		baseRevisionRef.current = restored ? restored.baseRevision : draftRevision;
		setDraft(initial);
		draftRef.current = initial;
		setResetPending(restored?.reset ?? false);
		resetPendingRef.current = restored?.reset ?? false;
		setDirty(Boolean(restored));
		dirtyRef.current = Boolean(restored);
		if (restored) toast.info("Your unsaved draft is restored.");
		setEditing(true);
		editingRef.current = true;
		setPanel("catalog");
		setPast([]);
		setFuture([]);
	};
	const getHomeSnapshot = useCallback((): AssistantHomeSnapshot => {
		const metadata = profileMetadataRef.current;
		const candidate = editingRef.current
			? draftRef.current
			: runtimeLayoutRef.current;
		return {
			profileId: metadata.profileId ?? "",
			profileName: metadata.profileName,
			profileDescription: metadata.profileDescription,
			profileInterests: [...metadata.profileInterests],
			profileTags: [...metadata.profileTags],
			source: metadata.layoutSource,
			layout: structuredClone(candidate),
			baseLayout: structuredClone(baseLayoutRef.current),
			defaultLayout: structuredClone(defaultLayoutRef.current),
			editing: editingRef.current,
			dirty: dirtyRef.current,
			baseFingerprint: baseFingerprintRef.current,
			candidateFingerprint: homeLayoutFingerprint(candidate),
		};
	}, []);
	const stageHomeLayout = useCallback(
		(
			candidate: IHomeLayout,
			guard: AssistantHomeStageGuard,
		): AssistantHomeStageResult => {
			const activeProfileId = profileMetadataRef.current.profileId ?? "";
			const current = editingRef.current
				? draftRef.current
				: runtimeLayoutRef.current;
			const currentFingerprint = homeLayoutFingerprint(current);
			if (admin || !activeProfileId) {
				return {
					status: "error",
					code: "home_surface_unavailable",
					message: "A personal Home editor is not available.",
					profileId: activeProfileId,
					candidateFingerprint: currentFingerprint,
				};
			}
			if (
				savingRef.current ||
				runtimeSavingRef.current ||
				jsonOpenRef.current ||
				confirmRef.current ||
				dragRef.current ||
				editorRef.current?.querySelector("[data-home-resizing]")
			) {
				return {
					status: "error",
					code: "home_editor_busy",
					message:
						"Finish the active Home save, dialog, drag, resize, or JSON edit before applying a generated layout.",
					profileId: activeProfileId,
					candidateFingerprint: currentFingerprint,
				};
			}
			if (guard.expectedProfileId !== activeProfileId) {
				return {
					status: "stale",
					code: "home_profile_changed",
					message: `The active profile changed to '${activeProfileId}'. Read Home context again before applying.`,
					profileId: activeProfileId,
					candidateFingerprint: currentFingerprint,
				};
			}
			if (guard.expectedFingerprint !== currentFingerprint) {
				return {
					status: "stale",
					code: "home_layout_changed",
					message:
						"The visible Home draft changed. Read Home context again and merge the user's latest edits.",
					profileId: activeProfileId,
					candidateFingerprint: currentFingerprint,
				};
			}

			let candidateSource: string;
			try {
				candidateSource = JSON.stringify(candidate);
			} catch {
				return {
					status: "error",
					code: "home_layout_not_json",
					message: "The staged Home layout must be JSON-serializable.",
					profileId: activeProfileId,
					candidateFingerprint: currentFingerprint,
				};
			}
			const parsed = parseHomeLayoutJson(candidateSource);
			if (!parsed.ok) {
				return {
					status: "error",
					code: "home_layout_invalid",
					message: parsed.error,
					profileId: activeProfileId,
					candidateFingerprint: currentFingerprint,
				};
			}
			const next = structuredClone(parsed.layout);
			const nextFingerprint = homeLayoutFingerprint(next);
			const changed = !homeLayoutsEqual(current, next);
			if (!changed) {
				return {
					status: "staged",
					changed: false,
					profileId: activeProfileId,
					baseFingerprint: baseFingerprintRef.current,
					candidateFingerprint: currentFingerprint,
				};
			}

			if (!editingRef.current) {
				draftSessionRef.current = homeDrafts.claim(draftKey);
				baseRevisionRef.current = draftRevisionRef.current;
				baseLayoutRef.current = structuredClone(current);
				baseFingerprintRef.current = currentFingerprint;
				setPast([{ layout: structuredClone(current), reset: false }]);
			} else {
				setPast((history) => [
					...history.slice(-49),
					{
						layout: structuredClone(current),
						reset: resetPendingRef.current,
					},
				]);
			}
			setFuture([]);
			setDraft(next);
			draftRef.current = next;
			setDirty(true);
			dirtyRef.current = true;
			setResetPending(false);
			resetPendingRef.current = false;
			setEditing(true);
			editingRef.current = true;
			setPanel(null);
			setSelectedId(null);
			setAnnouncement(
				"FlowPilot staged a Home layout. Review it, then Save or Cancel.",
			);
			return {
				status: "staged",
				changed: true,
				profileId: activeProfileId,
				baseFingerprint: baseFingerprintRef.current,
				candidateFingerprint: nextFingerprint,
			};
		},
		[admin, draftKey],
	);
	useEffect(() => {
		if (admin || !profileId) return;
		const surface = {
			getSnapshot: getHomeSnapshot,
			stageLayout: stageHomeLayout,
		};
		useAssistantSurface.getState().setHomeSurface(surface);
		return () => {
			if (useAssistantSurface.getState().homeSurface === surface) {
				useAssistantSurface.getState().setHomeSurface(null);
			}
		};
	}, [admin, profileId, getHomeSnapshot, stageHomeLayout]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: the snapshot inputs are the trigger; FlowPilot rereads the snapshot on each event.
	useEffect(() => {
		if (!admin && profileId) {
			window.dispatchEvent(new Event("flowpilot:home-snapshot-changed"));
		}
	}, [admin, profileId, draft, runtimeLayout, editing, dirty]);
	const applyJson = useCallback(
		(value: IHomeLayout) => {
			if (homeLayoutsEqual(draft, value)) {
				setAnnouncement("JSON layout already matches the draft.");
				return;
			}
			change(value);
			setSelectedId(null);
			setPanel(null);
			setAnnouncement("JSON layout applied. Save to keep it.");
		},
		[change, draft],
	);
	const add = (presetId: string, beforeId?: string) => {
		if (draft.widgets.length >= MAX_HOME_WIDGETS) {
			toast.error(`A home can contain up to ${MAX_HOME_WIDGETS} widgets.`);
			return;
		}
		const widget = createHomeWidget(presetId);
		change((page) => {
			const widgets = [...page.widgets];
			const index = beforeId
				? widgets.findIndex((item) => item.id === beforeId)
				: -1;
			widgets.splice(index < 0 ? widgets.length : index, 0, widget);
			return { ...page, widgets };
		});
		setSelectedId(widget.id);
		setPanel("settings");
		setAnnouncement(`${widget.title} added`);
	};
	const dragStart = ({ active }: DragStartEvent) => {
		lastPlacement.current = null;
		const preset = String(active.id).startsWith("preset:");
		if (preset && draft.widgets.length >= MAX_HOME_WIDGETS) {
			toast.error(`A home can contain up to ${MAX_HOME_WIDGETS} widgets.`);
			return;
		}
		const widget = preset
			? createHomeWidget(String(active.id).slice(7))
			: draft.widgets.find((item) => item.id === active.id);
		if (!widget) return;
		const element = preset
			? null
			: [
					...(editorRef.current?.querySelectorAll<HTMLElement>(
						"[data-home-widget]",
					) ?? []),
				].find((item) => item.dataset.homeWidget === widget.id);
		const box = element?.getBoundingClientRect();
		const snapshot = element ? cloneWidgetPreview(element) : null;
		setDragState({
			widget,
			preset,
			widgets: draft.widgets,
			inside: !preset,
			snapshot: snapshot ?? null,
			width: box?.width ?? 280,
			height: box?.height ?? 100,
		});
		setAnnouncement(
			`Moving ${widget.title ?? "widget"}. Use arrow keys to choose a position, Space to place, or Escape to cancel.`,
		);
	};
	const dragMove = (event: DragMoveEvent) => {
		const currentDrag = dragRef.current;
		const canvas =
			editorRef.current?.querySelector<HTMLElement>("[data-home-canvas]");
		if (!currentDrag || !canvas) return;
		let index: number | null = null;
		if (pointer.current) {
			const scroll =
				editorRef.current?.querySelector<HTMLElement>("[data-home-scroll]")
					?.scrollTop ?? 0;
			const previous = lastPlacement.current;
			if (
				previous &&
				previous.x === pointer.current.x &&
				previous.y === pointer.current.y &&
				previous.scroll === scroll
			)
				return;
			// Layout changes also trigger collision events. Only physical movement or scrolling chooses a new slot.
			lastPlacement.current = { ...pointer.current, scroll };
			const box = canvas.getBoundingClientRect();
			const rects = [
				...canvas.querySelectorAll<HTMLElement>("[data-home-widget]"),
			].map((element) => ({
				id: element.dataset.homeWidget ?? "",
				...widgetBounds(element),
			}));
			index = homeInsertionIndex(
				currentDrag.widgets,
				currentDrag.widget.id,
				pointer.current,
				box,
				rects,
			);
		} else return;
		if (index === null) {
			if (currentDrag.inside) setDragState({ ...currentDrag, inside: false });
			return;
		}
		const next = insertHomeWidget(
			currentDrag.widgets,
			currentDrag.widget,
			index,
		);
		if (
			!currentDrag.inside ||
			next.some((widget, i) => widget.id !== currentDrag.widgets[i]?.id)
		) {
			setDragState({ ...currentDrag, widgets: next, inside: true });
			setAnnouncement(
				`${currentDrag.widget.title ?? "Widget"}, position ${index + 1} of ${next.length}`,
			);
		}
	};
	const dragEnd = (_event: DragEndEvent) => {
		const currentDrag = dragRef.current;
		setDragState(null);
		pointer.current = null;
		if (!editing || saving || !currentDrag?.inside) return;
		if (
			currentDrag.widgets.some(
				(item, index) => item.id !== draft.widgets[index]?.id,
			) ||
			currentDrag.widgets.length !== draft.widgets.length
		) {
			change({ ...draft, widgets: currentDrag.widgets });
			setSelectedId(currentDrag.widget.id);
			setAnnouncement(`${currentDrag.widget.title ?? "Widget"} placed`);
		}
	};
	const duplicate = (widget: IHomeWidget) => {
		if (draft.widgets.length >= MAX_HOME_WIDGETS) return;
		const clone = { ...structuredClone(widget), id: crypto.randomUUID() };
		change((page) => {
			const widgets = [...page.widgets];
			widgets.splice(
				widgets.findIndex((item) => item.id === widget.id) + 1,
				0,
				clone,
			);
			return { ...page, widgets };
		});
		setSelectedId(clone.id);
		setPanel("settings");
	};
	const remove = (widget: IHomeWidget) => {
		change((page) => ({
			...page,
			widgets: page.widgets.filter((item) => item.id !== widget.id),
		}));
		if (selectedId === widget.id) {
			setSelectedId(null);
			setPanel("catalog");
		}
		setAnnouncement(`${widget.title ?? "Widget"} removed. Undo is available.`);
	};
	const move = (widget: IHomeWidget, offset: number) => {
		const index = draft.widgets.findIndex((item) => item.id === widget.id);
		const target = draft.widgets[index + offset];
		if (target) change((page) => moveHomeWidget(page, widget.id, target.id));
	};
	const reset = () => {
		change(structuredClone(defaultLayout));
		setResetPending(true);
		setConfirm(null);
		setSelectedId(null);
		setPanel("catalog");
	};
	const editWithFlowPilot = () => {
		if (!editingRef.current) begin();
		requestOpenAssistant();
	};
	const floatingControls = !admin && !editing;
	const controlsRevealed =
		controlsNear || optionsOpen || hasDraft || runtimeSaving;

	return (
		<div
			ref={editorRef}
			className="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-background"
			data-home-editor
			data-editing={editing}
			onPointerMove={(event) => {
				if (!floatingControls || event.pointerType === "touch") return;
				const bounds = controlsRef.current?.getBoundingClientRect();
				if (!bounds) return;
				setControlsNear(
					event.clientX >= bounds.left - 100 &&
						event.clientX <= bounds.right + 100 &&
						event.clientY >= bounds.top - 100 &&
						event.clientY <= bounds.bottom + 100,
				);
			}}
			onPointerLeave={() => setControlsNear(false)}
		>
			<div
				ref={controlsRef}
				data-home-controls
				data-floating={floatingControls}
				data-revealed={controlsRevealed}
				className={cn(
					"z-20 flex items-center gap-1.5",
					floatingControls
						? "absolute right-4 top-3 rounded-xl border border-border/50 bg-background/90 p-1 shadow-sm backdrop-blur-xl transition-opacity duration-200 motion-reduce:transition-none max-md:right-2 max-md:top-1 max-md:border-0 max-md:bg-transparent max-md:shadow-none max-md:backdrop-blur-none sm:right-7"
						: "sticky top-0 min-h-14 shrink-0 flex-wrap justify-between gap-x-4 gap-y-2 border-b border-border/40 bg-background/95 px-4 py-2.5 backdrop-blur-xl sm:px-7",
					floatingControls &&
						!controlsRevealed &&
						"[@media(hover:hover)_and_(pointer:fine)]:pointer-events-none [@media(hover:hover)_and_(pointer:fine)]:opacity-0 focus-within:!pointer-events-auto focus-within:!opacity-100",
				)}
			>
				{!floatingControls && (
					<div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
						<span className="text-sm font-semibold tracking-tight">
							{admin ? "Default home" : editing ? "Customize" : "Home"}
						</span>
						<span
							className={cn(
								"text-xs",
								editing && dirty
									? "text-amber-600 dark:text-amber-400"
									: "text-muted-foreground",
							)}
						>
							{editing
								? dirty
									? "Unsaved changes"
									: "Editing layout"
								: runtimeSaving
									? "Saving…"
									: hasDraft
										? "Draft available"
										: sourceLabel}
						</span>
						{toolbar}
					</div>
				)}
				<div className="flex flex-wrap items-center gap-1.5">
					{editing ? (
						<>
							<Button
								variant="ghost"
								size="icon"
								className="h-8 w-8"
								aria-label="Undo layout change"
								disabled={!past.length || saving}
								onClick={undo}
							>
								<Undo2 className="h-4 w-4" />
							</Button>
							<Button
								variant="ghost"
								size="icon"
								className="h-8 w-8"
								aria-label="Redo layout change"
								disabled={!future.length || saving}
								onClick={redo}
							>
								<Redo2 className="h-4 w-4" />
							</Button>
							<Button
								variant="outline"
								size="sm"
								onClick={() => setPanel(panel === "catalog" ? null : "catalog")}
								aria-label="Add widget"
								disabled={saving}
							>
								<Plus className="h-4 w-4" />
								<span className="hidden min-[400px]:inline">Add widget</span>
							</Button>
							<DropdownMenu>
								<DropdownMenuTrigger asChild>
									<Button
										ref={layoutOptionsRef}
										variant="ghost"
										size="icon"
										className="h-8 w-8"
										aria-label="Layout options"
									>
										<MoreHorizontal className="h-4 w-4" />
									</Button>
								</DropdownMenuTrigger>
								<DropdownMenuContent
									align="end"
									className="w-56"
									onCloseAutoFocus={(event) => {
										if (jsonOpenRef.current) event.preventDefault();
									}}
								>
									{!admin && (
										<DropdownMenuItem
											onSelect={editWithFlowPilot}
											disabled={saving}
										>
											<Sparkles className="h-4 w-4" />
											Edit with FlowPilot
										</DropdownMenuItem>
									)}
									<DropdownMenuItem
										onSelect={() => {
											setPanel(null);
											setJsonOpen(true);
										}}
										disabled={saving}
									>
										<Code2 className="h-4 w-4" />
										Edit JSON
									</DropdownMenuItem>
									<DropdownMenuSeparator />
									<DropdownMenuLabel>Preview size</DropdownMenuLabel>
									<DropdownMenuRadioGroup
										value={preview}
										onValueChange={(value) =>
											setPreview(value as typeof preview)
										}
									>
										{(
											[
												{ id: "desktop", label: "Desktop", icon: Monitor },
												{ id: "tablet", label: "Tablet", icon: Tablet },
												{ id: "phone", label: "Phone", icon: Smartphone },
											] as const
										).map(({ id, label, icon: Icon }) => (
											<DropdownMenuRadioItem
												key={id}
												value={id}
												disabled={saving}
												aria-label={`Preview ${id} layout`}
											>
												<Icon className="h-4 w-4" />
												{label}
											</DropdownMenuRadioItem>
										))}
									</DropdownMenuRadioGroup>
									<DropdownMenuSeparator />
									<DropdownMenuItem
										disabled={saving}
										onSelect={() => {
											change(createDefaultHomeLayout());
											setSelectedId(null);
											setPanel(null);
											setAnnouncement(
												"Flow-Like starter layout loaded. Save to apply it.",
											);
										}}
									>
										<Sparkles className="h-4 w-4" />
										Use Flow-Like starter
									</DropdownMenuItem>
									<DropdownMenuSeparator />
									<DropdownMenuItem
										onSelect={() => setConfirm("reset")}
										disabled={saving}
									>
										<RotateCcw className="h-4 w-4" />
										{admin ? "Use inherited default" : "Reset to default"}
									</DropdownMenuItem>
								</DropdownMenuContent>
							</DropdownMenu>
							<Button
								variant="ghost"
								size="sm"
								disabled={saving}
								onClick={() =>
									dirty ? setConfirm("discard") : finishEditing()
								}
							>
								Cancel
							</Button>
							<Button
								size="sm"
								onClick={() => void save()}
								disabled={saving || disabled || !!saveBlocked}
								title={saveBlocked}
							>
								{saving ? (
									<Loader2 className="h-4 w-4 animate-spin" />
								) : (
									<Check className="h-4 w-4" />
								)}
								{admin ? "Publish" : "Save"}
							</Button>
						</>
					) : (
						<>
							<Button
								variant={floatingControls ? "ghost" : "outline"}
								size="sm"
								className={
									floatingControls
										? "max-sm:h-10 max-sm:w-10 max-sm:p-0"
										: undefined
								}
								aria-label={
									runtimeSaving
										? "Saving layout"
										: hasDraft
											? "Resume editing"
											: admin
												? "Edit default"
												: "Customize"
								}
								onClick={begin}
								disabled={disabled || runtimeSaving}
							>
								{runtimeSaving ? (
									<Loader2 className="h-3.5 w-3.5 animate-spin" />
								) : (
									<Pencil className="h-3.5 w-3.5" />
								)}
								<span
									className={floatingControls ? "max-sm:sr-only" : undefined}
								>
									{runtimeSaving
										? "Saving…"
										: hasDraft
											? "Resume editing"
											: admin
												? "Edit default"
												: "Customize"}
								</span>
							</Button>
							{!admin && (
								<DropdownMenu open={optionsOpen} onOpenChange={setOptionsOpen}>
									<DropdownMenuTrigger asChild>
										<Button
											variant="ghost"
											size="icon"
											className="h-8 w-8 max-sm:h-10 max-sm:w-10"
											aria-label="Layout options"
											disabled={disabled || runtimeSaving}
										>
											<MoreHorizontal className="h-4 w-4" />
										</Button>
									</DropdownMenuTrigger>
									<DropdownMenuContent align="end">
										<DropdownMenuItem onSelect={editWithFlowPilot}>
											<Sparkles className="h-4 w-4" />
											Edit with FlowPilot
										</DropdownMenuItem>
									</DropdownMenuContent>
								</DropdownMenu>
							)}
						</>
					)}
				</div>
			</div>
			<DndContext
				sensors={sensors}
				measuring={{ droppable: { strategy: MeasuringStrategy.Always } }}
				collisionDetection={(args) => {
					pointer.current = args.pointerCoordinates;
					if (args.pointerCoordinates) {
						const hits = pointerWithin(args);
						const widget = hits.find((hit) => hit.id !== "home-canvas");
						return widget ? [widget] : hits;
					}
					return closestCenter({
						...args,
						droppableContainers: args.droppableContainers.filter(
							(item) => item.id !== "home-canvas" && item.id !== args.active.id,
						),
					});
				}}
				onDragStart={dragStart}
				onDragMove={dragMove}
				onDragOver={dragMove}
				onDragCancel={() => {
					setDragState(null);
					pointer.current = null;
					setAnnouncement("Move cancelled");
				}}
				onDragEnd={dragEnd}
			>
				<div
					className="relative flex min-h-0 flex-1"
					inert={saving || runtimeSaving}
				>
					<div
						data-home-scroll
						style={{ overflowAnchor: "none" }}
						className={cn(
							"min-w-0 flex-1 overflow-y-auto overscroll-contain px-4 py-6 sm:px-7 sm:py-8",
							editing && "bg-muted/20",
						)}
					>
						<div
							className={cn(
								"mx-auto transition-[max-width] duration-200",
								preview === "phone"
									? "max-w-[390px]"
									: preview === "tablet"
										? "max-w-[768px]"
										: "max-w-[1600px]",
							)}
						>
							{editing && (
								<div className="mb-5 flex items-center justify-between gap-3 text-xs text-muted-foreground">
									<span>Drag to arrange. Resize to make room.</span>
									<span className="tabular-nums">
										{current.widgets.length} widgets
									</span>
								</div>
							)}
							<HomeCanvas
								widgets={drag?.widgets ?? current.widgets}
								draggedId={drag?.widget.id}
								dropInside={drag?.inside ?? false}
								editing={editing}
								selectedId={selectedId}
								onSelect={(widget) => {
									setSelectedId(widget.id);
									setPanel("settings");
								}}
								onResize={(widget, size) => update(widget.id, { size })}
								onDuplicate={duplicate}
								onRemove={remove}
								onMove={move}
								onAdd={() => {
									if (!editing) begin();
									else setPanel("catalog");
								}}
								onConfigChange={
									admin && !editing
										? undefined
										: (widget, config) => {
												if (editing) update(widget.id, { config });
												else void saveRuntimeConfig(widget, config);
											}
								}
							/>
						</div>
					</div>
					{editing && panel && (
						<HomeWidgetPanel
							title={panel === "catalog" ? "Widget catalog" : "Widget settings"}
							onClose={() => setPanel(null)}
						>
							<div className="flex h-16 shrink-0 items-center justify-between border-b border-border/50 px-5">
								<div className="flex items-center gap-2">
									{panel === "settings" && (
										<Button
											variant="ghost"
											size="icon"
											className="-ml-2 h-7 w-7"
											onClick={() => setPanel("catalog")}
											aria-label="Back to widget catalog"
										>
											<ArrowLeft className="h-4 w-4" />
										</Button>
									)}
									<h2 className="text-sm font-semibold">
										{panel === "catalog"
											? "Make it your home"
											: "Widget settings"}
									</h2>
								</div>
								<Button
									variant="ghost"
									size="icon"
									className="h-7 w-7"
									aria-label="Close widget panel"
									onClick={() => setPanel(null)}
								>
									<X className="h-4 w-4" />
								</Button>
							</div>
							{panel === "catalog" ? (
								<WidgetCatalog onAdd={add} />
							) : selected ? (
								<WidgetInspector
									widget={selected}
									onChange={(values) => update(selected.id, values)}
									onRemove={() => remove(selected)}
								/>
							) : (
								<div className="p-5 text-sm text-muted-foreground">
									Select a widget to configure it.
								</div>
							)}
						</HomeWidgetPanel>
					)}
				</div>
				{typeof document !== "undefined" &&
					createPortal(
						<DragOverlay
							style={{ pointerEvents: "none" }}
							zIndex={80}
							adjustScale={false}
							dropAnimation={null}
							modifiers={[keepPreviewInWindow]}
						>
							{drag && <WidgetDragPreview drag={drag} />}
						</DragOverlay>,
						document.body,
					)}
			</DndContext>
			<div className="sr-only" aria-live="polite">
				{announcement}
			</div>
			<AlertDialog
				open={confirm !== null}
				onOpenChange={(open) => {
					if (!open) setConfirm(null);
				}}
			>
				<AlertDialogContent>
					<AlertDialogHeader>
						<AlertDialogTitle>
							{confirm === "reset"
								? admin
									? "Use the inherited default?"
									: "Reset your home?"
								: "Discard layout changes?"}
						</AlertDialogTitle>
						<AlertDialogDescription>
							{confirm === "reset"
								? "This replaces your draft with the latest default. Save to apply it and follow future default updates."
								: "Your saved home will stay as it was before you started editing."}
						</AlertDialogDescription>
					</AlertDialogHeader>
					<AlertDialogFooter>
						<AlertDialogCancel>Keep editing</AlertDialogCancel>
						<AlertDialogAction
							onClick={() => (confirm === "reset" ? reset() : finishEditing())}
						>
							{confirm === "reset" ? "Reset draft" : "Discard changes"}
						</AlertDialogAction>
					</AlertDialogFooter>
				</AlertDialogContent>
			</AlertDialog>
			{jsonOpen && (
				<HomeJsonEditor
					layout={draft}
					onApply={applyJson}
					onClose={() => setJsonOpen(false)}
					onRestoreFocus={() => layoutOptionsRef.current?.focus()}
				/>
			)}
		</div>
	);
}

function HomeWidgetPanel({
	title,
	onClose,
	children,
}: { title: string; onClose: () => void; children: ReactNode }) {
	const [narrow, setNarrow] = useState(
		() =>
			typeof window !== "undefined" &&
			window.matchMedia("(max-width: 1023px)").matches,
	);
	const returnFocus = useRef<HTMLElement | null>(
		typeof document !== "undefined"
			? (document.activeElement as HTMLElement)
			: null,
	);
	useEffect(() => {
		const media = window.matchMedia("(max-width: 1023px)");
		const update = () => setNarrow(media.matches);
		update();
		media.addEventListener("change", update);
		return () => media.removeEventListener("change", update);
	}, []);
	if (narrow)
		return (
			<Sheet
				open
				onOpenChange={(open) => {
					if (!open) onClose();
				}}
			>
				<SheetContent
					className="w-full max-w-[360px] gap-0 bg-background sm:max-w-[360px] [&>button]:hidden [&>div.relative]:min-h-0 [&>div.relative]:gap-0"
					onCloseAutoFocus={(event) => {
						event.preventDefault();
						returnFocus.current?.focus();
					}}
				>
					<SheetTitle className="sr-only">{title}</SheetTitle>
					<SheetDescription className="sr-only">
						Add and configure home widgets. Close this panel to return to your
						layout.
					</SheetDescription>
					{children}
				</SheetContent>
			</Sheet>
		);
	return (
		<aside
			className="flex w-[340px] shrink-0 flex-col border-l border-border/60 bg-background"
			aria-label={title}
		>
			{children}
		</aside>
	);
}

const keepPreviewInWindow: Modifier = ({
	transform,
	overlayNodeRect,
	windowRect,
}) => {
	if (!overlayNodeRect || !windowRect) return transform;
	const left = windowRect.left + 8 - overlayNodeRect.left;
	const right = windowRect.right - 8 - overlayNodeRect.right;
	const top = windowRect.top + 8 - overlayNodeRect.top;
	const bottom = windowRect.bottom - 8 - overlayNodeRect.bottom;
	return {
		...transform,
		x: Math.max(left, Math.min(right, transform.x)),
		y: Math.max(top, Math.min(bottom, transform.y)),
	};
};

function HomeWidgetStyles({ widgets }: { widgets: IHomeWidget[] }) {
	return widgets.map(
		(widget) =>
			widget.appearance.css && (
				<HomeWidgetStyle
					key={widget.id}
					id={widget.id}
					css={widget.appearance.css}
				/>
			),
	);
}

function HomeWidgetStyle({ id, css }: { id: string; css: string }) {
	const localCss = useMemo(
		() => localizeHomeWidgetKeyframes(css, id),
		[css, id],
	);
	return (
		<ScopedCustomCss
			css={localCss}
			scopeSelector={homeWidgetCssScope(id)}
			options={{ scopeRoot: true }}
		/>
	);
}

function cloneWidgetPreview(element: HTMLElement) {
	const box = element.getBoundingClientRect();
	const snapshot = element.cloneNode(true) as HTMLElement;
	snapshot.removeAttribute("data-home-widget");
	snapshot.removeAttribute("data-home-placeholder");
	snapshot.removeAttribute("id");
	for (const node of snapshot.querySelectorAll("[id]"))
		node.removeAttribute("id");
	for (const node of snapshot.querySelectorAll("[data-home-drop-hint]"))
		node.remove();
	snapshot
		.querySelector("[data-home-widget-style]")
		?.classList.remove(...HOME_PLACEHOLDER_CLASS_LIST);
	Object.assign(snapshot.style, {
		width: `${box.width}px`,
		height: `${box.height}px`,
		transform: "none",
		margin: "0",
		opacity: "1",
	});
	return snapshot;
}

function rectValues(rect: DOMRect) {
	return {
		left: rect.left,
		top: rect.top,
		right: rect.right,
		bottom: rect.bottom,
	};
}

function widgetBounds(element: HTMLElement) {
	const bounds = rectValues(element.getBoundingClientRect());
	const transform = getComputedStyle(element).transform;
	if (transform === "none") return bounds;
	const matrix = new DOMMatrixReadOnly(transform);
	return {
		left: bounds.left - matrix.m41,
		right: bounds.right - matrix.m41,
		top: bounds.top - matrix.m42,
		bottom: bounds.bottom - matrix.m42,
	};
}

function WidgetDragPreview({
	drag,
}: {
	drag: {
		widget: IHomeWidget;
		snapshot: HTMLElement | null;
		width: number;
		height: number;
	};
}) {
	const ref = useRef<HTMLDivElement>(null);
	useLayoutEffect(() => {
		if (!ref.current || !drag.snapshot) return;
		ref.current.replaceChildren(drag.snapshot);
	}, [drag.snapshot]);
	return drag.snapshot ? (
		<div
			ref={ref}
			aria-hidden
			inert
			data-home-drag-preview
			className="pointer-events-none overflow-hidden rounded-2xl bg-background shadow-2xl ring-2 ring-primary/60"
			style={{ width: drag.width, height: drag.height, opacity: 0.94 }}
		/>
	) : (
		<div
			data-home-drag-preview
			className="flex w-64 items-center gap-3 rounded-xl border border-primary/40 bg-background p-4 shadow-2xl"
		>
			<HomeWidgetIcon
				name={getHomeWidgetPreset(drag.widget)?.icon}
				className="size-6 text-primary"
			/>
			<div className="min-w-0">
				<p className="truncate text-sm font-semibold">{drag.widget.title}</p>
				<p className="mt-1 text-xs text-muted-foreground">
					Place anywhere on your home
				</p>
			</div>
		</div>
	);
}

function HomeCanvas({
	widgets,
	draggedId,
	dropInside,
	editing,
	selectedId,
	onSelect,
	onResize,
	onDuplicate,
	onRemove,
	onMove,
	onAdd,
	onConfigChange,
}: {
	widgets: IHomeWidget[];
	draggedId?: string;
	dropInside: boolean;
	editing: boolean;
	selectedId: string | null;
	onSelect: (widget: IHomeWidget) => void;
	onResize: (widget: IHomeWidget, size: IHomeWidget["size"]) => void;
	onDuplicate: (widget: IHomeWidget) => void;
	onRemove: (widget: IHomeWidget) => void;
	onMove: (widget: IHomeWidget, offset: number) => void;
	onAdd: () => void;
	onConfigChange?: (
		widget: IHomeWidget,
		config: Record<string, unknown>,
	) => void;
}) {
	const ref = useRef<HTMLDivElement | null>(null);
	const [width, setWidth] = useState(1200);
	const { setNodeRef, isOver } = useDroppable({
		id: "home-canvas",
		disabled: !editing,
	});
	useEffect(() => {
		if (!ref.current) return;
		const observer = new ResizeObserver(([entry]) =>
			setWidth(entry.contentRect.width),
		);
		observer.observe(ref.current);
		return () => observer.disconnect();
	}, []);
	const columns = responsiveHomeColumns(width);
	const positions = useRef(new Map<string, { left: number; top: number }>());
	const order = widgets.map((widget) => widget.id).join("|");
	// biome-ignore lint/correctness/useExhaustiveDependencies: Re-measure after React changes widget order.
	useLayoutEffect(() => {
		const nodes =
			ref.current?.querySelectorAll<HTMLElement>("[data-home-widget]");
		if (!nodes) return;
		const next = new Map<string, { left: number; top: number }>();
		const animate =
			editing && !window.matchMedia("(prefers-reduced-motion: reduce)").matches;
		for (const node of nodes) {
			const id = node.dataset.homeWidget ?? "";
			const bounds = widgetBounds(node);
			next.set(id, { left: bounds.left, top: bounds.top });
			const before = positions.current.get(id);
			for (const animation of node.getAnimations()) animation.cancel();
			if (!animate || !before || id === draggedId) continue;
			const x = before.left - bounds.left;
			const y = before.top - bounds.top;
			if (Math.abs(x) + Math.abs(y) > 1)
				node.animate(
					[
						{ transform: `translate(${x}px, ${y}px)` },
						{ transform: "translate(0, 0)" },
					],
					{ duration: 160, easing: "cubic-bezier(0.2, 0.8, 0.2, 1)" },
				);
		}
		positions.current = next;
	}, [order, editing, draggedId]);
	return (
		<div
			ref={(node) => {
				ref.current = node;
				setNodeRef(node);
			}}
			className={cn(
				"min-h-40 rounded-xl",
				isOver && editing && "ring-1 ring-primary/20",
			)}
			data-home-canvas
			data-grid-columns={columns}
		>
			<HomeWidgetStyles widgets={widgets} />
			<SortableContext
				items={widgets.map((widget) => widget.id)}
				strategy={rectSortingStrategy}
			>
				<div
					className="grid items-stretch"
					style={{
						gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))`,
						gridAutoRows: "auto",
						gap: `${HOME_GRID_GAP}px`,
					}}
				>
					{widgets.map((widget, index) => (
						<HomeWidgetFrame
							key={widget.id}
							widget={widget}
							placeholder={widget.id === draggedId}
							activeDrop={widget.id === draggedId && dropInside}
							editing={editing}
							selected={selectedId === widget.id}
							columns={columns}
							canvasWidth={width}
							first={index === 0}
							last={index === widgets.length - 1}
							onSelect={() => onSelect(widget)}
							onResize={(size) => onResize(widget, size)}
							onDuplicate={() => onDuplicate(widget)}
							onRemove={() => onRemove(widget)}
							onMove={(offset) => onMove(widget, offset)}
							onConfigChange={
								onConfigChange
									? (config) => onConfigChange(widget, config)
									: undefined
							}
						/>
					))}
				</div>
			</SortableContext>
			{(editing || !widgets.length) && (
				<button
					type="button"
					className="mt-5 flex min-h-28 w-full flex-col items-center justify-center gap-2 rounded-2xl border border-dashed border-border bg-background/40 px-4 py-6 text-sm text-muted-foreground transition-colors hover:border-primary/50 hover:bg-primary/5 hover:text-foreground"
					onClick={onAdd}
				>
					<span className="flex h-9 w-9 items-center justify-center rounded-full bg-muted">
						<Plus className="h-5 w-5" />
					</span>
					{widgets.length
						? "Add a widget or drop one here"
						: "Your space, your way. Add your first widget."}
				</button>
			)}
		</div>
	);
}

function HomeWidgetFrame({
	widget,
	placeholder,
	activeDrop,
	editing,
	selected,
	columns,
	canvasWidth,
	first,
	last,
	onSelect,
	onResize,
	onDuplicate,
	onRemove,
	onMove,
	onConfigChange,
}: {
	widget: IHomeWidget;
	placeholder: boolean;
	activeDrop: boolean;
	editing: boolean;
	selected: boolean;
	columns: number;
	canvasWidth: number;
	first: boolean;
	last: boolean;
	onSelect: () => void;
	onResize: (size: IHomeWidget["size"]) => void;
	onDuplicate: () => void;
	onRemove: () => void;
	onMove: (offset: number) => void;
	onConfigChange?: (config: Record<string, unknown>) => void;
}) {
	const { attributes, listeners, setNodeRef } = useSortable({
		id: widget.id,
		disabled: !editing,
	});
	const [resize, setResize] = useState<IHomeWidget["size"] | null>(null);
	const resizeRef = useRef<IHomeWidget["size"] | null>(null);
	const origin = useRef<{
		x: number;
		y: number;
		size: IHomeWidget["size"];
		height: number;
	} | null>(null);
	const frameRef = useRef<HTMLElement | null>(null);
	const attachFrame = useCallback(
		(node: HTMLElement | null) => {
			frameRef.current = node;
			setNodeRef(node);
		},
		[setNodeRef],
	);
	// Only widgets with their own classes pay for the runtime Tailwind compiler.
	const attachStyledSurface = useRuntimeTailwindRef();
	const contentRef = useRef<HTMLDivElement>(null);
	const [contentHeight, setContentHeight] = useState(120);
	const [dataState, setDataState] = useState("");
	useEffect(() => {
		const cancel = (event: KeyboardEvent) => {
			if (event.key !== "Escape" || !origin.current) return;
			event.preventDefault();
			event.stopPropagation();
			origin.current = null;
			resizeRef.current = null;
			setResize(null);
		};
		window.addEventListener("keydown", cancel, true);
		return () => window.removeEventListener("keydown", cancel, true);
	}, []);
	const size = resize ?? widget.size;
	const autoHeight = homeWidgetAutoHeight({ ...widget, size });
	useLayoutEffect(() => {
		const content = contentRef.current;
		if (!content) return;
		const measure = () =>
			setContentHeight(Math.ceil(content.getBoundingClientRect().height) + 2);
		const readDataState = () =>
			setDataState(
				content.querySelector<HTMLElement>("[data-home-data-state]")?.dataset
					.homeDataState ?? "",
			);
		const observer = new ResizeObserver(measure);
		observer.observe(content);
		const mutations = new MutationObserver(readDataState);
		mutations.observe(content, {
			subtree: true,
			childList: true,
			attributes: true,
			attributeFilter: ["data-home-data-state"],
		});
		readDataState();
		measure();
		return () => {
			observer.disconnect();
			mutations.disconnect();
		};
	}, []);
	const metric = ["stat", "metricstrip", "progress", "bullet"].includes(
		String(widget.config.visualization),
	);
	const bodyHeight =
		autoHeight && widget.type === "data" && dataState === "ready" && !metric
			? widget.config.visualization === "gauge"
				? 220
				: widget.config.visualization === "calendar"
					? 240
					: 280
			: undefined;
	const embedHeight =
		autoHeight && widget.type === "app-embed" && widget.config.appId
			? Math.max(360, homeWidgetHeight(widget))
			: undefined;
	const minHeight =
		widget.type === "saved-forecast"
			? 360
			: widget.type === "app-embed"
				? 240
				: widget.type === "data" && !metric
					? 220
					: 96;
	const height = autoHeight
		? Math.max(56, contentHeight)
		: Math.max(minHeight, homeWidgetHeight({ ...widget, size }));
	const resizedSize = (
		nextColumns: number,
		nextHeight: number,
	): IHomeWidget["size"] => {
		const height = Math.max(
			minHeight,
			Math.min(1240, Math.round(nextHeight / 8) * 8),
		);
		return {
			columns: Math.max(1, Math.min(12, nextColumns)),
			rows: Math.max(
				1,
				Math.min(
					12,
					Math.ceil(
						(height + HOME_GRID_GAP) / (HOME_ROW_HEIGHT + HOME_GRID_GAP),
					),
				),
			),
			heightMode: "fixed",
			height,
		};
	};
	const preset = getHomeWidgetPreset(widget);
	const ownHeader = [
		"section-heading",
		"greeting",
		"flowpilot",
		"bot-chat",
		"bot-crew",
		"bot-messages",
		"app-embed",
		"quick-actions",
		"app-spotlight",
		"app-ranking",
		"app-collection-feature",
		"model-spotlight",
		"workspace-pulse",
	].includes(widget.type);
	const style: CSSProperties = {
		...homeAppearanceStyle(widget.appearance),
		gridColumn: `span ${homeWidgetSpan(size.columns, columns)}`,
		height: autoHeight ? undefined : height,
		alignSelf: size.heightMode === "content" ? "start" : undefined,
		position: "relative",
	} as CSSProperties;
	return (
		<section
			ref={attachFrame}
			style={style}
			data-home-widget={widget.id}
			data-widget-type={widget.type}
			data-height-mode={autoHeight ? (size.heightMode ?? "auto") : "fixed"}
			data-home-resizing={resize ? "true" : undefined}
			data-home-placeholder={
				placeholder ? (activeDrop ? "active" : "outside") : undefined
			}
			className="group/widget relative flex min-h-0 min-w-0 flex-col"
		>
			{editing && !placeholder && (
				<div
					className={cn(
						"absolute top-2 inset-x-2 z-20 flex h-8 items-center justify-between gap-2 rounded-lg border border-border/70 bg-background/95 px-2 shadow-sm transition-opacity group-hover/widget:opacity-100 group-focus-within/widget:opacity-100",
						selected ? "opacity-100" : "opacity-0",
					)}
				>
					<button
						type="button"
						className="flex min-w-0 flex-1 cursor-grab touch-none items-center gap-2 text-left text-xs text-muted-foreground active:cursor-grabbing"
						{...attributes}
						{...listeners}
						aria-label={`Move ${widget.title ?? preset?.name ?? "widget"}`}
					>
						<GripVertical className="h-3.5 w-3.5 shrink-0" />
						<span className="truncate">
							{widget.title || preset?.name || widget.type}
						</span>
					</button>
					<span className="text-[10px] tabular-nums text-muted-foreground">
						{size.columns}/12 ·{" "}
						{autoHeight ? "Auto" : `${Math.round(height)}px`}
					</span>
					<Button
						variant="ghost"
						size="icon"
						className="h-6 w-6"
						onClick={onSelect}
						aria-label={`Configure ${widget.title ?? "widget"}`}
					>
						<Settings2 className="h-3 w-3" />
					</Button>
					<DropdownMenu>
						<DropdownMenuTrigger asChild>
							<Button
								variant="ghost"
								size="icon"
								className="h-6 w-6"
								aria-label={`Options for ${widget.title ?? "widget"}`}
							>
								<MoreHorizontal className="h-3.5 w-3.5" />
							</Button>
						</DropdownMenuTrigger>
						<DropdownMenuContent align="end">
							<DropdownMenuItem onSelect={onSelect}>
								<Settings2 className="h-4 w-4" />
								Configure
							</DropdownMenuItem>
							<DropdownMenuItem onSelect={onDuplicate}>
								<Copy className="h-4 w-4" />
								Duplicate
							</DropdownMenuItem>
							<DropdownMenuItem disabled={first} onSelect={() => onMove(-1)}>
								<ArrowUp className="h-4 w-4" />
								Move earlier
							</DropdownMenuItem>
							<DropdownMenuItem disabled={last} onSelect={() => onMove(1)}>
								<ArrowDown className="h-4 w-4" />
								Move later
							</DropdownMenuItem>
							<DropdownMenuSeparator />
							<DropdownMenuItem
								onSelect={onRemove}
								className="text-destructive"
							>
								<Trash2 className="h-4 w-4" />
								Remove
							</DropdownMenuItem>
						</DropdownMenuContent>
					</DropdownMenu>
				</div>
			)}
			{placeholder && (
				<div
					data-home-drop-hint
					className="pointer-events-none absolute inset-0 z-30 flex items-start justify-start rounded-2xl bg-background/65 p-3 backdrop-blur-[1px]"
				>
					<span className="rounded-full border border-primary/30 bg-background px-4 py-2 text-xs font-medium text-primary shadow-sm">
						{activeDrop ? "Drop here" : "Move onto your home"}
					</span>
				</div>
			)}
			<div
				ref={widget.appearance.className ? attachStyledSurface : undefined}
				data-home-widget-style={widget.id}
				className={homeWidgetFrameClassName({
					appearance: widget.appearance,
					editing,
					selected,
					placeholder,
					autoHeight,
				})}
			>
				<div
					ref={contentRef}
					className={cn(
						"min-w-0",
						autoHeight && "flex flex-1 flex-col",
						(!autoHeight || embedHeight) && "flex h-full min-h-0 flex-col",
					)}
					style={{ height: embedHeight }}
				>
					{!ownHeader && (widget.title || widget.description) && (
						<header className="shrink-0 px-5 pt-5 pb-3">
							<h2 className="flex items-center gap-2 text-base font-semibold tracking-tight">
								<HomeWidgetIcon
									name={preset?.icon}
									className="h-4 w-4 shrink-0 text-[var(--home-accent)]"
								/>
								{widget.title}
							</h2>
							{widget.description && (
								<p className="mt-1.5 text-xs leading-relaxed text-muted-foreground">
									{widget.description}
								</p>
							)}
						</header>
					)}
					<div
						className={cn(
							"relative min-h-0 min-w-0",
							autoHeight && "flex flex-1 flex-col",
							(!autoHeight || embedHeight) && "flex-1 overflow-auto",
							!ownHeader && "px-5 pb-5",
							!ownHeader && !widget.title && !widget.description && "pt-5",
							ownHeader && autoHeight && !embedHeight && "overflow-hidden",
						)}
					>
						<WidgetErrorBoundary
							key={`${widget.id}:${widget.type}`}
							resetKey={JSON.stringify(widget.config)}
						>
							<div
								className={cn(
									"min-h-0 min-w-0",
									autoHeight && "flex flex-1 flex-col",
									(!autoHeight || embedHeight) && "h-full",
								)}
								style={{ height: bodyHeight }}
								inert={editing}
							>
								{widget.type === "data" ? (
									<HomeDataWidget widget={widget} editing={editing} />
								) : (
									<HomeWidgetContent
										widget={widget}
										editing={editing}
										onUpdate={onConfigChange}
									/>
								)}
							</div>
						</WidgetErrorBoundary>
					</div>
				</div>
			</div>
			{editing && (
				<button
					type="button"
					className="absolute inset-0 z-[1] cursor-grab active:cursor-grabbing"
					{...listeners}
					aria-label={`Select ${widget.title ?? "widget"}`}
					onClick={onSelect}
				/>
			)}
			{editing && !placeholder && (
				<button
					type="button"
					aria-label={`Resize ${widget.title ?? "widget"}`}
					title="Drag to resize. Use arrow keys for precise sizing."
					className="absolute bottom-0 right-0 z-10 flex h-7 w-7 cursor-nwse-resize touch-none items-center justify-center rounded-tl-lg bg-background/90 text-muted-foreground hover:bg-primary hover:text-primary-foreground focus-visible:outline-2 focus-visible:outline-primary"
					onPointerDown={(event) => {
						event.preventDefault();
						event.stopPropagation();
						event.currentTarget.setPointerCapture(event.pointerId);
						origin.current = {
							x: event.clientX,
							y: event.clientY,
							size: widget.size,
							height:
								frameRef.current?.getBoundingClientRect().height ?? height,
						};
						resizeRef.current = widget.size;
					}}
					onPointerMove={(event) => {
						if (!origin.current) return;
						const unit = (canvasWidth + HOME_GRID_GAP) / columns;
						const next = resizedSize(
							columns === 1
								? origin.current.size.columns
								: origin.current.size.columns +
										Math.round((event.clientX - origin.current.x) / unit) *
											(12 / columns),
							origin.current.height + event.clientY - origin.current.y,
						);
						resizeRef.current = next;
						setResize(next);
					}}
					onPointerUp={(event) => {
						if (!origin.current) return;
						event.currentTarget.releasePointerCapture(event.pointerId);
						origin.current = null;
						if (resizeRef.current) onResize(resizeRef.current);
						setResize(null);
						resizeRef.current = null;
					}}
					onPointerCancel={() => {
						origin.current = null;
						resizeRef.current = null;
						setResize(null);
					}}
					onKeyDown={(event) => {
						if (
							!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(
								event.key,
							)
						)
							return;
						event.preventDefault();
						event.stopPropagation();
						onResize(
							resizedSize(
								widget.size.columns +
									(event.key === "ArrowRight"
										? 1
										: event.key === "ArrowLeft"
											? -1
											: 0),
								(frameRef.current?.getBoundingClientRect().height ?? height) +
									(event.key === "ArrowDown"
										? 16
										: event.key === "ArrowUp"
											? -16
											: 0),
							),
						);
					}}
				>
					<Maximize2 className="h-3 w-3 rotate-90" />
				</button>
			)}
		</section>
	);
}

function WidgetCatalog({ onAdd }: { onAdd: (id: string) => void }) {
	const [query, setQuery] = useState("");
	const [category, setCategory] = useState<HomeWidgetCategory | "all">("all");
	const filtered = useMemo(
		() =>
			HOME_WIDGET_PRESETS.filter(
				(preset) =>
					(category === "all" || preset.category === category) &&
					`${preset.name} ${preset.description}`
						.toLowerCase()
						.includes(query.toLowerCase().trim()),
			),
		[query, category],
	);
	return (
		<>
			<div className="space-y-4 border-b border-border/50 p-5">
				<p className="text-xs leading-relaxed text-muted-foreground">
					Apps, insights, and a little space for you. Add a widget, then make it
					your own.
				</p>
				<div className="relative">
					<Search className="absolute left-3 top-3 h-4 w-4 text-muted-foreground" />
					<Input
						aria-label="Search widgets"
						placeholder={`Search ${HOME_WIDGET_PRESETS.length} widgets…`}
						value={query}
						onChange={(event) => setQuery(event.target.value)}
						className="pl-9"
					/>
				</div>
				<div className="flex flex-wrap gap-1.5">
					{CATEGORIES.map((item) => (
						<button
							type="button"
							key={item.id}
							onClick={() => setCategory(item.id)}
							aria-pressed={category === item.id}
							className={cn(
								"rounded-full border px-3 py-1.5 text-xs font-medium transition-colors",
								category === item.id
									? "border-foreground bg-foreground text-background"
									: "border-border/60 text-muted-foreground hover:border-foreground/30 hover:text-foreground",
							)}
						>
							{item.name}
						</button>
					))}
				</div>
			</div>
			<div className="min-h-0 flex-1 space-y-2 overflow-y-auto p-4">
				{filtered.map((preset) => (
					<CatalogItem
						key={preset.id}
						preset={preset}
						onAdd={() => onAdd(preset.id)}
					/>
				))}
				{!filtered.length && (
					<p className="py-10 text-center text-sm text-muted-foreground">
						No widgets match this search.
					</p>
				)}
			</div>
			<div className="border-t border-border/50 px-5 py-3 text-[11px] leading-relaxed text-muted-foreground">
				Click to add, or drag a widget onto your home.
			</div>
		</>
	);
}

function CatalogItem({
	preset,
	onAdd,
}: { preset: HomeWidgetPreset; onAdd: () => void }) {
	const { attributes, listeners, setNodeRef, isDragging } = useDraggable({
		id: `preset:${preset.id}`,
	});
	return (
		<div
			ref={setNodeRef}
			style={{
				zIndex: isDragging ? 60 : undefined,
			}}
			className={cn(
				"group flex items-start gap-3 rounded-xl border border-border/60 bg-card p-3 transition-colors hover:border-primary/40 hover:bg-accent/50",
				isDragging && "opacity-35",
			)}
		>
			<button
				type="button"
				{...attributes}
				{...listeners}
				className="mt-1.5 cursor-grab touch-none text-muted-foreground/50 hover:text-foreground"
				aria-label={`Drag ${preset.name} to home`}
			>
				<GripVertical className="h-3.5 w-3.5" />
			</button>
			<button
				type="button"
				onClick={onAdd}
				{...listeners}
				className="flex min-w-0 flex-1 items-start gap-3 text-left"
				aria-label={`Add ${preset.name}`}
			>
				<span
					className={cn(
						"flex h-10 w-10 shrink-0 items-center justify-center rounded-lg",
						preset.category === "data"
							? "bg-blue-500/10 text-blue-500"
							: preset.category === "apps"
								? "bg-orange-500/10 text-orange-500"
								: preset.category === "assistant"
									? "bg-violet-500/10 text-violet-500"
									: "bg-muted text-muted-foreground",
					)}
				>
					<HomeWidgetIcon name={preset.icon} className="h-5 w-5" />
				</span>
				<span className="min-w-0">
					<span className="block text-xs font-semibold leading-5">
						{preset.name}
					</span>
					<span className="mt-0.5 block text-[11px] leading-4 text-muted-foreground">
						{preset.description}
					</span>
				</span>
				<Plus className="mt-1 h-3.5 w-3.5 shrink-0 text-muted-foreground opacity-0 group-hover:opacity-100" />
			</button>
		</div>
	);
}

function WidgetInspector({
	widget,
	onChange,
	onRemove,
}: {
	widget: IHomeWidget;
	onChange: (values: Partial<IHomeWidget>) => void;
	onRemove: () => void;
}) {
	const preset = getHomeWidgetPreset(widget);
	const contentSuppliesTitle = ["app-spotlight", "model-spotlight"].includes(
		widget.type,
	);
	const collectionFeature = widget.type === "app-collection-feature";
	const editorOnlyTitle =
		contentSuppliesTitle ||
		["greeting", "quick-actions"].includes(widget.type) ||
		(widget.type === "workspace-pulse" && widget.config.mode === "strip") ||
		(widget.type === "flowpilot" && widget.config.mode === "bar") ||
		(widget.type === "bot-chat" && widget.config.mode === "bar");
	const supportsDescription = ![
		"greeting",
		"quick-actions",
		"flowpilot",
		"bot-chat",
		"bot-crew",
		"bot-messages",
		"workspace-pulse",
		"app-embed",
	].includes(widget.type);
	const surfaces = [
		"card",
		"borderless",
		"tinted",
		...([
			"app-spotlight",
			"app-ranking",
			"app-collection-feature",
			"model-spotlight",
		].includes(widget.type)
			? ["solid"]
			: []),
	];
	return (
		<div className="min-h-0 flex-1 overflow-y-auto">
			<div className="space-y-5 p-5">
				<div className="flex items-center gap-3 rounded-xl bg-muted/50 p-3">
					<HomeWidgetIcon
						name={preset?.icon}
						className="h-5 w-5 text-primary"
					/>
					<div>
						<p className="text-xs font-semibold">
							{preset?.name ?? widget.type}
						</p>
						<p className="text-[11px] text-muted-foreground">
							Changes appear on your canvas.
						</p>
					</div>
				</div>
				<div className="space-y-2">
					<Label htmlFor="home-widget-title">
						{editorOnlyTitle ? "Editor label" : "Title"}
					</Label>
					<Input
						id="home-widget-title"
						value={
							collectionFeature
								? String(widget.config.headline ?? widget.title ?? "")
								: (widget.title ?? "")
						}
						onChange={(event) =>
							onChange({
								title: event.target.value,
								...(collectionFeature
									? {
											config: {
												...widget.config,
												headline: event.target.value,
											},
										}
									: {}),
							})
						}
					/>
					{contentSuppliesTitle && (
						<p className="text-[11px] leading-relaxed text-muted-foreground">
							Used to identify this widget in the editor. Its visible headline
							comes from the selected app or model.
						</p>
					)}
					{editorOnlyTitle && !contentSuppliesTitle && (
						<p className="text-[11px] leading-relaxed text-muted-foreground">
							Identifies this widget in the editor. Configure its displayed
							content below.
						</p>
					)}
				</div>
				{supportsDescription && (
					<div className="space-y-2">
						<Label htmlFor="home-widget-description">
							{contentSuppliesTitle ? "Description override" : "Description"}
						</Label>
						<Textarea
							id="home-widget-description"
							value={
								collectionFeature
									? String(
											widget.config.description ?? widget.description ?? "",
										)
									: (widget.description ?? "")
							}
							onChange={(event) =>
								onChange({
									description: event.target.value,
									...(collectionFeature
										? {
												config: {
													...widget.config,
													description: event.target.value,
												},
											}
										: {}),
								})
							}
							rows={2}
							placeholder="Add a little context"
						/>
						{contentSuppliesTitle && (
							<p className="text-[11px] leading-relaxed text-muted-foreground">
								Leave blank to use the selected app or model's description.
							</p>
						)}
					</div>
				)}
				<div className="grid grid-cols-2 gap-3">
					<div className="space-y-2">
						<Label htmlFor="home-widget-width">Width</Label>
						<select
							id="home-widget-width"
							className="h-9 w-full rounded-md border border-input bg-background px-2 text-sm"
							value={widget.size.columns}
							onChange={(event) =>
								event.target.value !== "custom" &&
								onChange({
									size: { ...widget.size, columns: Number(event.target.value) },
								})
							}
						>
							{Array.from({ length: 12 }, (_, index) => index + 1).map(
								(size) => (
									<option key={size} value={size}>
										{size} / 12
									</option>
								),
							)}
						</select>
					</div>
					<div className="space-y-2">
						<Label htmlFor="home-widget-height">Height</Label>
						<select
							id="home-widget-height"
							className="h-9 w-full rounded-md border border-input bg-background px-2 text-sm"
							value={
								homeWidgetAutoHeight(widget)
									? (widget.size.heightMode ?? "auto")
									: widget.size.height
										? "custom"
										: Math.max(widget.size.rows, minimumHomeWidgetRows(widget))
							}
							onChange={(event) =>
								event.target.value !== "custom" &&
								onChange({
									size:
										event.target.value === "auto" ||
										event.target.value === "content"
											? {
													...widget.size,
													heightMode: event.target.value as "auto" | "content",
													height: undefined,
												}
											: {
													...widget.size,
													rows: Number(event.target.value),
													heightMode: "fixed",
													height: undefined,
												},
								})
							}
						>
							<option value="auto">Match row</option>
							<option value="content">Fit content</option>
							{widget.size.height && (
								<option value="custom">{widget.size.height}px</option>
							)}
							{Array.from(
								{ length: 13 - minimumHomeWidgetRows(widget) },
								(_, index) => index + minimumHomeWidgetRows(widget),
							).map((size) => (
								<option key={size} value={size}>
									{size} {size === 1 ? "row" : "rows"}
								</option>
							))}
						</select>
					</div>
				</div>
				<div className="space-y-2">
					<Label htmlFor="home-widget-style">Widget surface</Label>
					<select
						id="home-widget-style"
						className="h-9 w-full rounded-md border border-input bg-background px-2 text-sm"
						value={
							surfaces.includes(widget.appearance.variant)
								? widget.appearance.variant
								: "card"
						}
						onChange={(event) =>
							onChange({
								appearance: {
									...widget.appearance,
									variant: event.target.value,
								},
							})
						}
					>
						{surfaces.map((variant) => (
							<option key={variant} value={variant}>
								{variant.charAt(0).toUpperCase() + variant.slice(1)}
							</option>
						))}
					</select>
				</div>
				<div className="space-y-2">
					<Label>Accent</Label>
					<div className="flex flex-wrap gap-2">
						{Object.entries(ACCENTS).map(([name, color]) => (
							<button
								type="button"
								key={name}
								aria-label={`${name} accent`}
								aria-pressed={widget.appearance.accent === name}
								onClick={() =>
									onChange({
										appearance: { ...widget.appearance, accent: name },
									})
								}
								className={cn(
									"flex h-7 w-7 items-center justify-center rounded-full border-2",
									widget.appearance.accent === name
										? "border-foreground"
										: "border-transparent",
								)}
								style={{ backgroundColor: color }}
							>
								{widget.appearance.accent === name && (
									<Check className="h-3 w-3 text-background" />
								)}
							</button>
						))}
					</div>
				</div>
				<WidgetClassNameField
					value={widget.appearance.className}
					onChange={(className) =>
						onChange({
							appearance: withAppearanceText(
								widget.appearance,
								"className",
								className,
							),
						})
					}
				/>
				<WidgetCssField
					key={widget.id}
					value={widget.appearance.css}
					onChange={(css) =>
						onChange({
							appearance: withAppearanceText(widget.appearance, "css", css),
						})
					}
				/>
			</div>
			<div className="border-t border-border/60 p-5">
				{widget.type === "data" ? (
					<HomeDataWidgetSettings
						widget={widget}
						onChange={(config) => onChange({ config })}
					/>
				) : (
					<HomeWidgetSettings
						widget={widget}
						onChange={(config) => onChange({ config })}
					/>
				)}
			</div>
			<div className="border-t border-border/60 p-5">
				<Button
					variant="outline"
					size="sm"
					className="w-full text-destructive"
					onClick={onRemove}
				>
					<Trash2 className="h-3.5 w-3.5" />
					Remove widget
				</Button>
			</div>
		</div>
	);
}

function WidgetClassNameField({
	value,
	onChange,
}: {
	value?: string;
	onChange: (className: string | undefined) => void;
}) {
	const { t } = useTranslation("flow");
	const [draft, setDraft] = useState(value ?? "");
	const [synced, setSynced] = useState(value);
	// Keep the typed spacing unless the saved classes changed elsewhere, e.g. undo or FlowPilot.
	if (synced !== value) {
		setSynced(value);
		if (normalizeHomeWidgetClassName(draft) !== value) setDraft(value ?? "");
	}
	return (
		<div className="space-y-2">
			<Label htmlFor="home-widget-classes">{t("tailwindClasses2")}</Label>
			<Textarea
				id="home-widget-classes"
				value={draft}
				onChange={(event) => {
					setDraft(event.target.value);
					const next = normalizeHomeWidgetClassName(event.target.value);
					if (next !== value) onChange(next);
				}}
				rows={2}
				maxLength={MAX_HOME_WIDGET_CLASS_NAME_BYTES}
				placeholder="rounded-3xl border-primary/40 bg-primary/10 [&_h2]:text-lg"
				spellCheck={false}
				autoComplete="off"
				autoCorrect="off"
				autoCapitalize="off"
				className="font-mono text-xs"
			/>
			<p className="text-[11px] leading-relaxed text-muted-foreground">
				{t("homeWidgetClassesHint")}
			</p>
		</div>
	);
}

function withAppearanceText(
	appearance: IHomeWidget["appearance"],
	field: "className" | "css",
	value: string | undefined,
): IHomeWidget["appearance"] {
	const { [field]: _previous, ...rest } = appearance;
	return value ? { ...rest, [field]: value } : rest;
}

function WidgetCssField({
	value,
	onChange,
}: {
	value?: string;
	onChange: (css: string | undefined) => void;
}) {
	const { t } = useTranslation("flow");
	const bytes = useMemo(
		() => new TextEncoder().encode(value ?? "").byteLength,
		[value],
	);
	return (
		<div className="space-y-2">
			<Label>{t("customCss")}</Label>
			<MonacoCodeEditor
				value={value ?? ""}
				onChange={(source) => {
					const next = normalizeHomeWidgetCss(source);
					if (next !== value) onChange(next);
				}}
				language="css"
				height="150px"
				autoFocus={false}
				ariaLabel={t("customCss")}
				consumeMouseWheel={false}
			/>
			<p className="text-[11px] leading-relaxed text-muted-foreground">
				{t("homeWidgetCssHint")}
			</p>
			{bytes > MAX_HOME_WIDGET_CSS_BYTES && (
				<p className="text-[11px] text-destructive">
					{t("homeWidgetCssTooLarge", {
						bytes,
						max: MAX_HOME_WIDGET_CSS_BYTES,
					})}
				</p>
			)}
		</div>
	);
}

class WidgetErrorBoundary extends Component<
	{ children: ReactNode; resetKey: string },
	{ failed: boolean }
> {
	state = { failed: false };
	componentDidUpdate(previous: { resetKey: string }) {
		if (this.state.failed && previous.resetKey !== this.props.resetKey)
			this.setState({ failed: false });
	}
	static getDerivedStateFromError() {
		return { failed: true };
	}
	render() {
		return this.state.failed ? (
			<div className="flex h-full min-h-24 flex-col items-center justify-center gap-3 p-4 text-center text-sm text-muted-foreground">
				<p>This widget could not be displayed.</p>
				<Button
					variant="outline"
					size="sm"
					onClick={() => this.setState({ failed: false })}
				>
					Try again
				</Button>
			</div>
		) : (
			this.props.children
		);
	}
}
