"use client";

import { useTranslation } from "@flow-like/locales";
import { SparklesIcon } from "lucide-react";
import {
	type CSSProperties,
	useCallback,
	useEffect,
	useId,
	useRef,
	useState,
} from "react";
import { createPortal } from "react-dom";
import {
	GuideSpotlight,
	type IRect,
	findGuideTarget,
	useGuideTargetRect,
} from "../guide/guide-spotlight";
import { Button } from "../ui/button";

/** The `data-guide` mark of a full-screen app's handle. */
export const APP_HANDLE_GUIDE_TARGET = "app-handle";

const SEEN_KEY = "flow-like:app-handle-tour:v1";
/** Lets the app's first screen settle before the page dims. */
export const HANDLE_TOUR_DELAY_MS = 700;
const CARD_MAX_WIDTH = 320;
const CARD_GAP = 14;
const SCREEN_MARGIN = 16;
const CARET = 12;

/** `point`: the page dims around the handle. `sheet`: the handle's sheet is open on its first visit. */
export type HandleTourPhase = "off" | "point" | "sheet";

function tourSeen(): boolean {
	try {
		return localStorage.getItem(SEEN_KEY) === "done";
	} catch {
		return true;
	}
}

function markTourSeen() {
	try {
		localStorage.setItem(SEEN_KEY, "done");
	} catch {}
}

export interface HandleTour {
	phase: HandleTourPhase;
	/** The handle's sheet opened: the tour moves into it, and finding it alone counts as seen. */
	opened: () => void;
	closed: () => void;
	finish: () => void;
}

/**
 * Once per phone: the first full-screen app points at its handle, since the dots in the status
 * bar or the thin edge tab are easy to miss. It starts a moment after the handle shows, unless
 * `blocked` (the sheet is open or the handle is moving), and never again once seen or skipped.
 */
export function useHandleTour(blocked: boolean): HandleTour {
	const [phase, setPhase] = useState<HandleTourPhase>("off");
	const phaseRef = useRef(phase);
	phaseRef.current = phase;

	useEffect(() => {
		if (blocked || phase !== "off" || tourSeen()) return;
		const timer = window.setTimeout(() => {
			if (findGuideTarget(APP_HANDLE_GUIDE_TARGET)) setPhase("point");
		}, HANDLE_TOUR_DELAY_MS);
		return () => window.clearTimeout(timer);
	}, [blocked, phase]);

	const finish = useCallback(() => {
		markTourSeen();
		setPhase("off");
	}, []);
	const opened = useCallback(() => {
		if (phaseRef.current === "point") setPhase("sheet");
		else markTourSeen();
	}, []);
	const closed = useCallback(() => {
		if (phaseRef.current === "sheet") finish();
	}, [finish]);

	return { phase, opened, closed, finish };
}

interface CardPlacement {
	card: CSSProperties;
	caret: CSSProperties;
}

/** Below a handle in the status bar, beside a tab on the edge; the caret points at its middle. */
function placeCard(rect: IRect, edge: boolean): CardPlacement {
	const screen = window.innerWidth;
	const middleX = rect.left + rect.width / 2;
	const middleY = rect.top + rect.height / 2;
	if (!edge) {
		const width = Math.min(CARD_MAX_WIDTH, screen - SCREEN_MARGIN * 2);
		const left =
			middleX > screen / 2 ? screen - SCREEN_MARGIN - width : SCREEN_MARGIN;
		const caretLeft = Math.min(
			Math.max(middleX - left - CARET / 2, CARET),
			width - CARET * 2,
		);
		return {
			card: { top: rect.top + rect.height + CARD_GAP, left, width },
			caret: { top: -CARET / 2, left: caretLeft },
		};
	}
	const onLeft = middleX < screen / 2;
	const width = Math.min(
		CARD_MAX_WIDTH,
		(onLeft ? screen - rect.left - rect.width : rect.left) -
			CARD_GAP -
			SCREEN_MARGIN,
	);
	const left = onLeft
		? rect.left + rect.width + CARD_GAP
		: rect.left - CARD_GAP - width;
	return {
		card: { top: middleY, left, width, transform: "translateY(-50%)" },
		caret: {
			top: `calc(50% - ${CARET / 2}px)`,
			...(onLeft ? { left: -CARET / 2 } : { right: -CARET / 2 }),
		},
	};
}

/** Four panels around the handle: the page washes out and taps on it end the tour, the handle stays live. */
function Scrim({
	rect,
	onDismiss,
}: Readonly<{ rect: IRect; onDismiss: () => void }>) {
	const bottom = rect.top + rect.height;
	const right = rect.left + rect.width;
	const panels: CSSProperties[] = [
		{ top: 0, left: 0, right: 0, height: Math.max(0, rect.top) },
		{ top: bottom, left: 0, right: 0, bottom: 0 },
		{
			top: rect.top,
			height: rect.height,
			left: 0,
			width: Math.max(0, rect.left),
		},
		{ top: rect.top, height: rect.height, left: right, right: 0 },
	];
	return panels.map((style, index) => (
		<button
			// biome-ignore lint/suspicious/noArrayIndexKey: the four sides never reorder.
			key={index}
			type="button"
			tabIndex={-1}
			aria-hidden
			data-fl-handle-tour-scrim
			onClick={onDismiss}
			className="pointer-events-auto absolute bg-background/75 backdrop-blur-[2px]"
			style={style}
		/>
	));
}

/**
 * The tour's first step: the page washes out around the handle, a ring pulses on it, and a card
 * beside it says what it is. The real handle stays live in the gap, so the person taps it
 * themselves; "Show me" opens it for them.
 */
export function HandleTourPointer({
	appName,
	edge,
	onShow,
	onDismiss,
}: Readonly<{
	appName: string;
	/** The handle is a tab on the screen's edge rather than dots in the status bar. */
	edge: boolean;
	onShow: () => void;
	onDismiss: () => void;
}>) {
	const { t } = useTranslation("nav");
	const rect = useGuideTargetRect(APP_HANDLE_GUIDE_TARGET);
	const showRef = useRef<HTMLButtonElement>(null);
	const titleId = useId();
	const bodyId = useId();
	const shown = rect !== null;

	useEffect(() => {
		if (shown) showRef.current?.focus({ preventScroll: true });
	}, [shown]);

	useEffect(() => {
		const onKey = (event: KeyboardEvent) => {
			if (event.key === "Escape") onDismiss();
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, [onDismiss]);

	if (!rect || typeof document === "undefined") return null;
	const placement = placeCard(rect, edge);
	return (
		<>
			{createPortal(
				<div
					data-fl-handle-tour
					className="pointer-events-none fixed inset-0 z-69"
				>
					<Scrim rect={rect} onDismiss={onDismiss} />
					<dialog
						open
						aria-labelledby={titleId}
						aria-describedby={bodyId}
						className="pointer-events-auto absolute m-0 flex max-w-none flex-col gap-2 rounded-xl border-0 bg-foreground p-3.5 text-background shadow-xl"
						style={placement.card}
					>
						<span
							aria-hidden
							className="absolute size-3 rotate-45 bg-foreground"
							style={placement.caret}
						/>
						<div className="flex items-center gap-2">
							<span className="flex size-5 shrink-0 items-center justify-center rounded-md bg-primary text-primary-foreground">
								<SparklesIcon className="size-3" aria-hidden />
							</span>
							<p id={titleId} className="m-0 font-semibold text-sm">
								{t("mobile.app.tour.title", "Your way back")}
							</p>
						</div>
						<p
							id={bodyId}
							className="m-0 text-[13px] text-background/80 leading-relaxed"
						>
							{edge
								? t(
										"mobile.app.tour.bodyEdge",
										"{{app}} fills the screen. Tap the tab on the edge for its pages and to get back to Flow-Like.",
										{ app: appName },
									)
								: t(
										"mobile.app.tour.bodyEar",
										"{{app}} fills the screen. Tap the dots up here for its pages and to get back to Flow-Like.",
										{ app: appName },
									)}
						</p>
						<div className="flex items-center gap-1.5 pt-0.5">
							<Button ref={showRef} size="sm" className="h-9" onClick={onShow}>
								{t("mobile.app.tour.show", "Show me")}
							</Button>
							<Button
								size="sm"
								variant="ghost"
								className="ml-auto h-9 text-background/80 hover:bg-background/10 hover:text-background"
								onClick={onDismiss}
							>
								{t("mobile.app.tour.dismiss", "Got it")}
							</Button>
						</div>
					</dialog>
				</div>,
				document.body,
			)}
			<GuideSpotlight target={APP_HANDLE_GUIDE_TARGET} />
		</>
	);
}

/** The tour's last step, in the handle's sheet above the way back. */
export function HandleTourTip({
	edge,
	onDone,
}: Readonly<{ edge: boolean; onDone: () => void }>) {
	const { t } = useTranslation("nav");
	return (
		<output
			data-fl-handle-tour-tip
			className="mx-1 mb-1.5 flex items-start gap-3 rounded-xl bg-primary/10 px-3 py-2.5"
		>
			<SparklesIcon
				className="mt-0.5 size-4 shrink-0 text-primary"
				aria-hidden
			/>
			<span className="flex-1 text-[13px] leading-snug">
				{edge
					? t(
							"mobile.app.tour.tipEdge",
							"Back to Flow-Like takes you home. Hold the tab to move it out of the way.",
						)
					: t(
							"mobile.app.tour.tipEar",
							"Back to Flow-Like takes you home. Hold the dots to move them out of the way.",
						)}
			</span>
			<button
				type="button"
				onClick={onDone}
				className="-my-1 shrink-0 rounded-full px-2.5 py-1 font-semibold text-[13px] text-primary outline-none hover:bg-primary/10 focus-visible:ring-2 focus-visible:ring-ring"
			>
				{t("mobile.app.tour.dismiss", "Got it")}
			</button>
		</output>
	);
}
