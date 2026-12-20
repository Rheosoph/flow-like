/**
 * Where a full-screen app's handle sits on a phone. The ears are the strips of the status bar
 * beside the camera, which no app draws in; the edges are a thin tab a third of the way down.
 */
export type HandleSpot = "ear-right" | "ear-left" | "edge-left" | "edge-right";

export const HANDLE_SPOTS: readonly HandleSpot[] = [
	"ear-right",
	"ear-left",
	"edge-left",
	"edge-right",
];

/**
 * The shortest status bar with room for the handle under the clock. Dynamic Island iPhones have
 * 59px or more; notch iPhones (44–50px), the iPhone SE (20px) and most Android phones fall back to
 * the edge tab.
 */
export const EAR_MIN_HEIGHT = 54;

const PREFIX = "flow-like:app-handle:v1:";

export function isEar(spot: HandleSpot): boolean {
	return spot === "ear-right" || spot === "ear-left";
}

export function parseHandleSpot(
	value: string | null | undefined,
): HandleSpot | null {
	return HANDLE_SPOTS.find((spot) => spot === value) ?? null;
}

/** The spots this screen offers: the ears only where the status bar is tall enough. */
export function availableHandleSpots(hasEars: boolean): HandleSpot[] {
	return HANDLE_SPOTS.filter((spot) => hasEars || !isEar(spot));
}

/**
 * The spot to draw: the one the person chose for this app, else the right ear, else the left
 * edge, away from the page's scroll bar on the right. A chosen ear on a screen without ears (or a
 * phone turned sideways) moves to the left edge too.
 */
export function resolveHandleSpot(
	saved: HandleSpot | null,
	hasEars: boolean,
): HandleSpot {
	const spot = saved ?? "ear-right";
	if (hasEars || !isEar(spot)) return spot;
	return "edge-left";
}

/** The spot whose centre is closest to where the handle was let go. */
export function nearestHandleSpot(
	point: Readonly<{ x: number; y: number }>,
	centers: ReadonlyMap<HandleSpot, Readonly<{ x: number; y: number }>>,
): HandleSpot | null {
	let best: HandleSpot | null = null;
	let bestDistance = Number.POSITIVE_INFINITY;
	for (const [spot, center] of centers) {
		const distance = Math.hypot(center.x - point.x, center.y - point.y);
		if (distance < bestDistance) {
			best = spot;
			bestDistance = distance;
		}
	}
	return best;
}

/** Kept per app and per device: each app has its own layout, each phone its own status bar. */
export function handleSpotKey(appId: string): string {
	return PREFIX + appId;
}

export function readHandleSpot(appId: string): HandleSpot | null {
	try {
		return parseHandleSpot(localStorage.getItem(handleSpotKey(appId)));
	} catch {
		return null;
	}
}

export function writeHandleSpot(appId: string, spot: HandleSpot): void {
	try {
		localStorage.setItem(handleSpotKey(appId), spot);
	} catch {
		/* Without storage the handle stays where it was put until the page reloads. */
	}
}
