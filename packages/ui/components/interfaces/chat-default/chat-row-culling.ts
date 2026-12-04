import { firstRowPast, transcriptRows } from "./chat-scroll-memory";

const FAR_ATTRIBUTE = "data-fl-chat-row-far";
const PLACEHOLDER_SELECTOR = "[data-fl-chat-message-placeholder]";
/** Rows further than this many viewport heights from the visible part skip rendering. */
const NEAR_VIEWPORTS = 2;

function cull(row: HTMLElement, height: number): void {
	row.setAttribute(FAR_ATTRIBUTE, "");
	row.style.setProperty("contain-intrinsic-height", `${height}px`);
	row.style.setProperty("content-visibility", "auto");
}

function lift(row: HTMLElement): void {
	row.removeAttribute(FAR_ATTRIBUTE);
	row.style.removeProperty("content-visibility");
	row.style.removeProperty("contain-intrinsic-height");
}

/** Rows with an index in `[start, end)` are near the visible part of the transcript. */
function nearRows(container: HTMLElement) {
	const height = container.clientHeight;
	if (height === 0) return null;
	const rows = transcriptRows(container);
	const view = container.getBoundingClientRect();
	const margin = height * NEAR_VIEWPORTS;
	return {
		rows,
		start: firstRowPast(rows, (box) => box.bottom > view.top - margin),
		end: firstRowPast(rows, (box) => box.top >= view.bottom + margin),
	};
}

/**
 * Lets rows far outside the viewport skip rendering. WebKit walks every mounted row's positioned
 * boxes on each frame that lays anything out, so a long transcript made every composer keystroke
 * cost tens of milliseconds. A far row keeps its measured height and skips its contents.
 * Placeholders stay as they are: they are cheap, and their reveal observer must see them.
 *
 * Run it once scrolling settles: WebKit drops its scroll-anchoring adjustment for a frame in which
 * rows of the scroller change style, so culling mid-scroll let rows revealed above the viewport
 * push the transcript down.
 */
export function cullDistantRows(container: HTMLElement): void {
	const near = nearRows(container);
	if (!near) return;
	const toCull: [HTMLElement, number][] = [];
	const toLift: HTMLElement[] = [];
	near.rows.forEach((row, index) => {
		const far = index < near.start || index >= near.end;
		if (far === row.hasAttribute(FAR_ATTRIBUTE)) return;
		if (!far) toLift.push(row);
		else if (!row.querySelector(PLACEHOLDER_SELECTOR))
			toCull.push([row, row.getBoundingClientRect().height]);
	});
	for (const row of toLift) lift(row);
	for (const [row, height] of toCull) cull(row, height);
}

/**
 * Renders culled rows the reader is scrolling toward, before they come into view: a culled row's
 * containment would clip hover menus and reaction corners.
 */
export function liftNearRows(container: HTMLElement): void {
	const near = nearRows(container);
	if (!near) return;
	for (let index = near.start; index < near.end; index++) {
		const row = near.rows[index];
		if (row.hasAttribute(FAR_ATTRIBUTE)) lift(row);
	}
}

/** Renders every row again, e.g. after a width change made the kept heights stale. */
export function liftCulledRows(container: HTMLElement): void {
	for (const row of container.querySelectorAll<HTMLElement>(
		`:scope > [${FAR_ATTRIBUTE}]`,
	)) {
		lift(row);
	}
}
