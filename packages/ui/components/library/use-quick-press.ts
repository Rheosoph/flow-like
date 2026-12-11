"use client";

import {
	type KeyboardEvent,
	type MouseEvent,
	type PointerEvent,
	useCallback,
	useEffect,
	useMemo,
	useRef,
} from "react";

export const HOLD_MS = 450;
const MOVE_TOLERANCE_PX = 10;

export interface QuickPressHandlers {
	onClick: (event: MouseEvent) => void;
	onContextMenu: (event: MouseEvent) => void;
	onKeyDown: (event: KeyboardEvent) => void;
	onPointerDown: (event: PointerEvent) => void;
	onPointerMove: (event: PointerEvent) => void;
	onPointerUp: () => void;
	onPointerLeave: () => void;
	onPointerCancel: () => void;
}

/** A plain primary click: modified clicks are left to the browser (new tab, etc.). */
export function isPlainClick(event: MouseEvent): boolean {
	return (
		event.button === 0 &&
		!event.metaKey &&
		!event.ctrlKey &&
		!event.shiftKey &&
		!event.altKey
	);
}

/**
 * Click activates; right-click, Shift+F10, the context-menu key or a touch
 * hold opens quick settings instead.
 *
 * A hold fires before the finger lifts, so the click that follows it is
 * swallowed. Android also raises `contextmenu` on a long press, which would
 * open the same sheet twice; whichever comes first wins.
 */
export function useQuickPress({
	onActivate,
	onQuick,
}: Readonly<{
	onActivate: (event: MouseEvent) => void;
	onQuick: () => void;
}>): QuickPressHandlers {
	const timer = useRef<number | undefined>(undefined);
	const origin = useRef<{ x: number; y: number } | null>(null);
	const held = useRef(false);

	const cancel = useCallback(() => {
		window.clearTimeout(timer.current);
		timer.current = undefined;
		origin.current = null;
	}, []);

	useEffect(() => cancel, [cancel]);

	return useMemo<QuickPressHandlers>(
		() => ({
			onPointerDown: (event) => {
				held.current = false;
				if (event.pointerType !== "touch") return;
				cancel();
				origin.current = { x: event.clientX, y: event.clientY };
				timer.current = window.setTimeout(() => {
					timer.current = undefined;
					held.current = true;
					navigator.vibrate?.(8);
					onQuick();
				}, HOLD_MS);
			},
			onPointerMove: (event) => {
				const start = origin.current;
				if (!start) return;
				if (
					Math.hypot(event.clientX - start.x, event.clientY - start.y) >
					MOVE_TOLERANCE_PX
				) {
					cancel();
				}
			},
			onPointerUp: cancel,
			onPointerLeave: cancel,
			onPointerCancel: cancel,
			onClick: (event) => {
				if (held.current) {
					held.current = false;
					event.preventDefault();
					event.stopPropagation();
					return;
				}
				onActivate(event);
			},
			onContextMenu: (event) => {
				event.preventDefault();
				if (held.current) return;
				if (origin.current) held.current = true;
				cancel();
				onQuick();
			},
			onKeyDown: (event) => {
				if (
					event.key === "ContextMenu" ||
					(event.shiftKey && event.key === "F10")
				) {
					event.preventDefault();
					onQuick();
				}
			},
		}),
		[cancel, onActivate, onQuick],
	);
}
