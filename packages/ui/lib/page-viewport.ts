import { useCallback } from "react";

/** One percent of the page's visible height, published on the page scroller. */
export const PAGE_VIEWPORT_UNIT = "--fl-page-vh";

const VIEWPORT_HEIGHT_LENGTH =
	/(^|[\s(,*/+])(-?(?:\d+\.?\d*|\.\d+))(dvh|svh|lvh|vh)(?![\w-])/gi;

/**
 * Viewport-height lengths authored for a page mean the page's own viewport. On phones the window
 * also holds the safe areas and the bottom nav, so a literal `100dvh` overflows the page and clips
 * its bottom. Outside a page the variable is unset and every length keeps its original unit.
 */
export function pageViewportLengths(value: string): string {
	if (!/vh/i.test(value) || value.includes("url(")) return value;
	return value.replace(
		VIEWPORT_HEIGHT_LENGTH,
		(_, prefix: string, amount: string, unit: string) =>
			`${prefix}calc(${amount} * var(${PAGE_VIEWPORT_UNIT}, 1${unit}))`,
	);
}

/**
 * Ref for a page scroller: keeps PAGE_VIEWPORT_UNIT at one percent of its height. Capped at the
 * window height, so a host that lets the scroller grow with its content cannot feed a page's own
 * `100vh` back into it.
 */
export function usePageViewportRef() {
	return useCallback((element: HTMLElement | null) => {
		const view = element?.ownerDocument.defaultView;
		if (!element || !view) return;
		const publish = () => {
			const height = Math.min(element.clientHeight, view.innerHeight);
			if (height > 0) {
				element.style.setProperty(PAGE_VIEWPORT_UNIT, `${height / 100}px`);
			} else {
				element.style.removeProperty(PAGE_VIEWPORT_UNIT);
			}
		};
		publish();
		const observer =
			typeof view.ResizeObserver === "function"
				? new view.ResizeObserver(publish)
				: null;
		observer?.observe(element);
		view.addEventListener("resize", publish);
		return () => {
			observer?.disconnect();
			view.removeEventListener("resize", publish);
			element.style.removeProperty(PAGE_VIEWPORT_UNIT);
		};
	}, []);
}
