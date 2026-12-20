"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowLeft, Move } from "lucide-react";
import {
	type MouseEvent as ReactMouseEvent,
	type PointerEvent as ReactPointerEvent,
	type RefObject,
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { cn } from "../../lib/utils";
import {
	PHONE_ROW,
	PhoneSheet,
	PhoneSheetSeparator,
} from "../app-shell/mobile/phone-sheet";
import { ShellLink } from "../app-shell/shell-link";
import {
	RunningTasksIndicator,
	needsYou,
	useExecutionTasks,
} from "../execution-indicator";
import { useMobileHeader } from "../ui/mobile-header";
import {
	EAR_MIN_HEIGHT,
	type HandleSpot,
	availableHandleSpots,
	isEar,
	nearestHandleSpot,
	readHandleSpot,
	resolveHandleSpot,
	writeHandleSpot,
} from "./app-handle-spot";
import {
	APP_HANDLE_GUIDE_TARGET,
	HandleTourPointer,
	HandleTourTip,
	useHandleTour,
} from "./phone-app-handle-tour";
import {
	AppIdentityBlock,
	AppLinkRows,
	PageRows,
	type PhoneAppTitleProps,
	useAppIdentity,
	usePagePick,
} from "./phone-app-title";

interface Point {
	x: number;
	y: number;
}

const SAFE_TOP = "var(--fl-safe-top, env(safe-area-inset-top, 0px))";
/** How long a finger rests on the handle before it comes loose to be moved. */
const HOLD_MS = 500;
/** Movement that turns a press into a swipe of the page, which the handle leaves alone. */
const SLOP = 10;
/** How far a press on an edge tab travels inwards before it opens the sheet. */
const PULL = 16;

/** The tap area of each spot: a whole ear of the status bar, or a strip on the edge. */
const SPOT_AREA: Record<HandleSpot, string> = {
	"ear-right": "top-0 right-0 w-32",
	"ear-left": "top-0 left-0 w-32",
	"edge-right": "top-1/3 right-0 h-19 w-6",
	"edge-left": "top-1/3 left-0 h-19 w-6",
};

/** The visible mark in that area: under the battery or the clock, or flush with the edge. */
const SPOT_MARK: Record<HandleSpot, string> = {
	"ear-right": "bottom-0.75 right-5.75 h-3 w-9 rounded-full",
	"ear-left": "bottom-0.75 left-11.5 h-3 w-9 rounded-full",
	"edge-right": "top-2.5 right-0 h-14 w-1.5 rounded-l",
	"edge-left": "top-2.5 left-0 h-14 w-1.5 rounded-r",
};

const HANDLE_AREA =
	"fixed z-40 touch-none select-none outline-none [-webkit-touch-callout:none] focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset";

function areaStyle(spot: HandleSpot) {
	return isEar(spot) ? { height: SAFE_TOP } : undefined;
}

/** The height of the status bar the page leaves free, kept current as the phone turns. */
function useSafeTop(probe: RefObject<HTMLElement | null>): number {
	const [height, setHeight] = useState(0);
	useLayoutEffect(() => {
		const node = probe.current;
		if (!node) return;
		const measure = () => setHeight(node.getBoundingClientRect().height);
		measure();
		if (typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(measure);
		observer.observe(node);
		return () => observer.disconnect();
	}, [probe]);
	return height;
}

function Dots({
	attention,
	tone,
}: Readonly<{ attention: boolean; tone: string }>) {
	return (
		<>
			<span className={cn("size-1 rounded-full", tone)} />
			<span className={cn("size-1 rounded-full", tone)} />
			<span
				className={cn("size-1 rounded-full", attention ? "bg-amber-500" : tone)}
			/>
		</>
	);
}

function HandleMark({
	spot,
	attention,
	markRef,
	className,
}: Readonly<{
	spot: HandleSpot;
	attention: boolean;
	markRef?: (node: HTMLSpanElement | null) => void;
	className?: string;
}>) {
	const ear = isEar(spot);
	return (
		<>
			<span
				ref={markRef}
				aria-hidden
				className={cn(
					"absolute",
					SPOT_MARK[spot],
					ear
						? "flex items-center justify-center gap-1 bg-foreground/18"
						: "bg-foreground/45 ring-1 ring-background/50",
					className,
				)}
			>
				{ear && <Dots attention={attention} tone="bg-foreground" />}
			</span>
			{!ear && attention && (
				<span
					aria-hidden
					className={cn(
						"absolute top-1 size-2 rounded-full bg-amber-500 ring-2 ring-background",
						spot === "edge-right" ? "right-0.5" : "left-0.5",
					)}
				/>
			)}
		</>
	);
}

interface HandleGestureOptions {
	/** The x direction towards the middle of the screen; a pull that way opens. 0: no pull. */
	inward: -1 | 0 | 1;
	onOpen: () => void;
	onHold: (point: Point) => void;
	onDrag: (point: Point) => void;
	onDrop: (point: Point, moved: boolean) => void;
}

/**
 * A tap or a pull inwards opens; a finger held still comes loose and follows. A touch that
 * wanders off first is a swipe of the page and ends the gesture. A mouse has no hold: a click
 * opens and a drag moves the handle straight away.
 */
function useHandleGesture(options: HandleGestureOptions) {
	const latest = useRef(options);
	useEffect(() => {
		latest.current = options;
	});
	const skipClick = useRef(false);
	const stop = useRef(() => {});
	useEffect(() => () => stop.current(), []);

	const onPointerDown = useCallback((event: ReactPointerEvent<HTMLElement>) => {
		if (event.button !== 0) return;
		stop.current();
		skipClick.current = false;
		const pointerId = event.pointerId;
		const mouse = event.pointerType === "mouse";
		const start = { x: event.clientX, y: event.clientY };
		let dragging = false;
		let travelled = 0;
		const comeLoose = () => {
			dragging = true;
			skipClick.current = true;
			latest.current.onHold(start);
		};
		const timer = mouse ? undefined : window.setTimeout(comeLoose, HOLD_MS);
		const move = (next: PointerEvent) => {
			if (next.pointerId !== pointerId) return;
			const point = { x: next.clientX, y: next.clientY };
			const dx = point.x - start.x;
			travelled = Math.max(travelled, Math.hypot(dx, point.y - start.y));
			if (!dragging && mouse && travelled > SLOP) comeLoose();
			if (dragging) {
				latest.current.onDrag(point);
				return;
			}
			const { inward } = latest.current;
			if (inward !== 0 && dx * inward > PULL) {
				skipClick.current = true;
				end();
				latest.current.onOpen();
				return;
			}
			if (travelled > SLOP) end();
		};
		const up = (next: PointerEvent) => {
			if (next.pointerId !== pointerId) return;
			const wasDragging = dragging;
			end();
			if (wasDragging) {
				latest.current.onDrop(
					{ x: next.clientX, y: next.clientY },
					travelled > SLOP,
				);
			}
			if (skipClick.current) {
				window.setTimeout(() => {
					skipClick.current = false;
				}, 400);
			}
		};
		const cancel = (next: PointerEvent) => {
			if (next.pointerId === pointerId) end();
		};
		function end() {
			window.clearTimeout(timer);
			window.removeEventListener("pointermove", move);
			window.removeEventListener("pointerup", up);
			window.removeEventListener("pointercancel", cancel);
			stop.current = () => {};
		}
		window.addEventListener("pointermove", move);
		window.addEventListener("pointerup", up);
		window.addEventListener("pointercancel", cancel);
		stop.current = end;
	}, []);

	const onClick = useCallback(() => {
		if (skipClick.current) {
			skipClick.current = false;
			return;
		}
		latest.current.onOpen();
	}, []);

	const onContextMenu = useCallback((event: ReactMouseEvent) => {
		event.preventDefault();
	}, []);

	return { onPointerDown, onClick, onContextMenu };
}

function inwardOf(spot: HandleSpot): -1 | 0 | 1 {
	if (spot === "edge-right") return -1;
	if (spot === "edge-left") return 1;
	return 0;
}

/**
 * Picking the handle's spot: every spot this phone offers, drawn as a dashed outline over a
 * washed-out page. The handle follows the finger and lands on the spot nearest to where it is let
 * go; a tap on a spot puts it there too, for anyone who cannot drag. Touching or scrolling the
 * page leaves, so the layer can never stand between the person and the app.
 */
function PlacementLayer({
	spots,
	current,
	attention,
	dragPoint,
	appName,
	markRefs,
	currentRef,
	onPlace,
	onCancel,
}: Readonly<{
	spots: readonly HandleSpot[];
	current: HandleSpot;
	attention: boolean;
	dragPoint: Point | null;
	appName: string;
	markRefs: RefObject<Map<HandleSpot, HTMLSpanElement>>;
	currentRef: RefObject<HTMLButtonElement | null>;
	onPlace: (spot: HandleSpot) => void;
	onCancel: () => void;
}>) {
	const { t } = useTranslation("nav");
	const labels: Record<HandleSpot, string> = {
		"ear-right": t("mobile.app.spot.earRight", "Top right"),
		"ear-left": t("mobile.app.spot.earLeft", "Top left"),
		"edge-right": t("mobile.app.spot.edgeRight", "Right edge"),
		"edge-left": t("mobile.app.spot.edgeLeft", "Left edge"),
	};

	useEffect(() => {
		const onKey = (event: KeyboardEvent) => {
			if (event.key === "Escape") onCancel();
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, [onCancel]);

	return (
		<dialog
			open
			aria-label={t(
				"mobile.app.moveTitle",
				"Drop it where it's out of the way",
			)}
			data-fl-handle-placement
			className="fixed inset-0 z-50 m-0 size-full max-h-none max-w-none border-0 bg-transparent p-0 text-foreground"
		>
			<button
				type="button"
				tabIndex={-1}
				aria-hidden
				data-fl-handle-veil
				onPointerDown={onCancel}
				onWheel={onCancel}
				className="absolute inset-0 bg-background/80 backdrop-blur-sm"
			/>
			{spots.map((spot) => (
				<button
					key={spot}
					ref={spot === current ? currentRef : undefined}
					type="button"
					aria-label={labels[spot]}
					aria-pressed={spot === current}
					onClick={() => onPlace(spot)}
					style={areaStyle(spot)}
					className={cn(HANDLE_AREA, "z-auto", SPOT_AREA[spot])}
				>
					<HandleMark
						spot={spot}
						attention={false}
						markRef={(node) => {
							if (node) markRefs.current.set(spot, node);
							else markRefs.current.delete(spot);
						}}
						className={cn(
							"outline-[1.5px] outline-offset-4",
							spot === current
								? "outline-primary outline-solid"
								: "outline-dashed outline-foreground/60",
						)}
					/>
				</button>
			))}
			{dragPoint && (
				<span
					aria-hidden
					className="pointer-events-none fixed flex h-6.5 w-11 -translate-x-1/2 -translate-y-1/2 -rotate-3 items-center justify-center gap-1 rounded-full bg-foreground shadow-lg"
					style={{ left: dragPoint.x, top: dragPoint.y }}
				>
					<Dots attention={attention} tone="bg-background" />
				</span>
			)}
			<div className="absolute inset-x-6 bottom-[calc(2.5rem+var(--fl-safe-bottom,0px))] flex items-center gap-3 rounded-2xl border border-border bg-card px-4 py-3.5 text-card-foreground shadow-xl">
				<div className="min-w-0 flex-1">
					<p className="text-[15px] font-semibold">
						{t("mobile.app.moveTitle", "Drop it where it's out of the way")}
					</p>
					<p className="mt-1 text-[13px] leading-snug text-muted-foreground">
						{t(
							"mobile.app.moveHint",
							"{{app}} keeps this spot on this phone.",
							{
								app: appName,
							},
						)}
					</p>
				</div>
				<button
					type="button"
					onClick={onCancel}
					className="h-11 shrink-0 rounded-full px-3 text-[15px] font-medium outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
				>
					{t("mobile.app.moveCancel", "Cancel")}
				</button>
			</div>
		</dialog>
	);
}

/**
 * A full-screen app's way back to Flow-Like on a phone: a small handle in the status bar's right
 * ear, or a tab on the left edge, clear of the scroll bar, where the status bar is too short.
 * Holding it lets the person move it to another free spot, kept per app on this phone. It opens
 * the app's sheet: run activity, the app's pages, About, All my apps and Back to Flow-Like. An
 * amber dot shows while a run asks something or failed.
 */
export function PhoneAppHandle({
	appId,
	routes = [],
	currentRoutePath,
	onNavigateRoute,
}: Readonly<PhoneAppTitleProps>) {
	const { t } = useTranslation("nav");
	const app = useAppIdentity(appId);
	const name = app?.name ?? t("mobile.app.unnamed", "This app");
	const attention = useExecutionTasks().some(needsYou);
	const probe = useRef<HTMLSpanElement | null>(null);
	const hasEars = useSafeTop(probe) >= EAR_MIN_HEIGHT;
	const [saved, setSaved] = useState(() => readHandleSpot(appId));
	const spot = resolveHandleSpot(saved, hasEars);
	const [open, setOpen] = useState(false);
	const [moving, setMoving] = useState(false);
	const [dragPoint, setDragPoint] = useState<Point | null>(null);
	const markRefs = useRef(new Map<HandleSpot, HTMLSpanElement>());
	const currentGhost = useRef<HTMLButtonElement | null>(null);

	const tour = useHandleTour(open || moving);
	const { opened, closed, finish: finishTour } = tour;
	const edge = !isEar(spot);

	const changeOpen = useCallback(
		(next: boolean) => {
			setOpen(next);
			if (next) opened();
			else closed();
		},
		[opened, closed],
	);
	const openSheet = useCallback(() => changeOpen(true), [changeOpen]);
	const close = useCallback(() => changeOpen(false), [changeOpen]);
	const pick = usePagePick(close, onNavigateRoute);
	const stopMoving = useCallback(() => {
		setMoving(false);
		setDragPoint(null);
	}, []);
	const place = useCallback(
		(next: HandleSpot) => {
			writeHandleSpot(appId, next);
			setSaved(next);
			stopMoving();
		},
		[appId, stopMoving],
	);
	const startMoving = useCallback(() => {
		finishTour();
		setOpen(false);
		setMoving(true);
	}, [finishTour]);

	const gesture = useHandleGesture({
		inward: inwardOf(spot),
		onOpen: openSheet,
		onHold: (point) => {
			finishTour();
			setMoving(true);
			setDragPoint(point);
		},
		onDrag: setDragPoint,
		onDrop: (point, moved) => {
			if (!moved) {
				setDragPoint(null);
				return;
			}
			const centers = new Map<HandleSpot, Point>();
			for (const [key, node] of markRefs.current) {
				const rect = node.getBoundingClientRect();
				centers.set(key, {
					x: rect.left + rect.width / 2,
					y: rect.top + rect.height / 2,
				});
			}
			const nearest = nearestHandleSpot(point, centers);
			if (nearest) place(nearest);
			else stopMoving();
		},
	});

	return (
		<>
			<span
				ref={probe}
				aria-hidden
				className="pointer-events-none invisible fixed top-0 left-0 w-px"
				style={{ height: SAFE_TOP }}
			/>
			<button
				type="button"
				data-fl-app-handle={spot}
				data-guide={APP_HANDLE_GUIDE_TARGET}
				aria-haspopup="dialog"
				aria-label={
					attention
						? t(
								"mobile.app.handleNeedsYou",
								"{{app}}: menu, something needs you",
								{
									app: name,
								},
							)
						: t("mobile.app.handle", "{{app}}: menu", { app: name })
				}
				style={areaStyle(spot)}
				className={cn(HANDLE_AREA, SPOT_AREA[spot], moving && "opacity-0")}
				{...gesture}
			>
				<HandleMark spot={spot} attention={attention} />
			</button>
			{tour.phase === "point" && (
				<HandleTourPointer
					appName={name}
					edge={edge}
					onShow={openSheet}
					onDismiss={finishTour}
				/>
			)}
			{moving && (
				<PlacementLayer
					spots={availableHandleSpots(hasEars)}
					current={spot}
					attention={attention}
					dragPoint={dragPoint}
					appName={name}
					markRefs={markRefs}
					currentRef={currentGhost}
					onPlace={place}
					onCancel={stopMoving}
				/>
			)}
			<PhoneSheet
				open={open}
				onOpenChange={changeOpen}
				title={name}
				onCloseAutoFocus={(event) => {
					if (!moving) return;
					event.preventDefault();
					currentGhost.current?.focus();
				}}
			>
				{app && <AppIdentityBlock app={app} />}
				<RunningTasksIndicator placement="sheet" />
				<PageRows
					routes={routes}
					currentRoutePath={currentRoutePath}
					onPick={onNavigateRoute ? pick : undefined}
				/>
				<AppLinkRows appId={appId} onNavigate={close} />
				<button type="button" onClick={startMoving} className={PHONE_ROW}>
					<Move aria-hidden />
					<span className="flex-1">
						{t("mobile.app.move", "Move this button")}
					</span>
				</button>
				<PhoneSheetSeparator />
				{tour.phase === "sheet" && (
					<HandleTourTip edge={edge} onDone={finishTour} />
				)}
				<ShellLink
					href="/"
					onClick={close}
					className={cn(
						PHONE_ROW,
						"font-semibold",
						tour.phase === "sheet" && "ring-2 ring-primary",
					)}
				>
					<ArrowLeft aria-hidden />
					<span className="flex-1">
						{t("mobile.app.back", "Back to Flow-Like")}
					</span>
				</ShellLink>
			</PhoneSheet>
		</>
	);
}

/**
 * Shows an app page full screen on a phone: the app bar gives way to the app's handle while the
 * page is on screen. A page parked in the background stays out of it.
 */
export function PhoneAppFullScreen({
	active,
	appId,
	routes,
	currentRoutePath,
	onNavigateRoute,
}: Readonly<PhoneAppTitleProps & { active: boolean }>) {
	useMobileHeader(
		active
			? {
					handle: (
						<PhoneAppHandle
							key={appId}
							appId={appId}
							routes={routes}
							currentRoutePath={currentRoutePath}
							onNavigateRoute={onNavigateRoute}
						/>
					),
				}
			: undefined,
		[active, appId, routes, currentRoutePath, onNavigateRoute],
	);
	return null;
}
