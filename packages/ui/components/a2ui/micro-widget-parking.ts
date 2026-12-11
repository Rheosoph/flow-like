import type { FlwMessageType } from "@flow-like/widget-sdk";

/** How long a widget on a parked page may still start actions after the page was parked or the host sent it something to answer. */
export const MICRO_WIDGET_PARKED_FOLLOW_UP_MS = 5_000;

/** Events a widget on a parked page may start in answer to a run; a widget that polls would otherwise keep itself going. */
export const MICRO_WIDGET_PARKED_ANSWERS = 5;

/** The widget starting up after its frame reloaded, and an upload the user started. Neither can repeat on its own. */
const STARTS: ReadonlySet<FlwMessageType> = new Set(["init", "file:result"]);

/** A run answered: a query or new inputs. */
const ANSWERS: ReadonlySet<FlwMessageType> = new Set(["query", "props:update"]);

export interface MicroWidgetParking {
	/** The page was shown (`true`) or parked behind another route (`false`). */
	setActive: (active: boolean, at: number) => void;
	/** The host posted an envelope of this type to the frame. */
	posted: (type: FlwMessageType, at: number) => void;
	/** Whether an event the widget sent at `at` may start the page's actions. An event let through as an answer uses one up. */
	admit: (at: number) => boolean;
	/** Counts an event that was not admitted; true for the first one since the page was parked. */
	dropped: () => boolean;
}

/**
 * A page kept mounted behind another route still runs its widgets, and a widget's timer would
 * keep starting workflows nobody sees. While the page is parked, an event starts its actions only
 * shortly after the page was parked, so what the user's last input set off still lands, or
 * shortly after the host sent the widget something to answer. Other events are dropped; shown
 * again, the page admits everything.
 */
export function createMicroWidgetParking(
	active: boolean,
	at: number,
): MicroWidgetParking {
	let parkedAt: number | null = active ? null : at;
	let startedUntil = Number.NEGATIVE_INFINITY;
	let answeredUntil = Number.NEGATIVE_INFINITY;
	let answersLeft = MICRO_WIDGET_PARKED_ANSWERS;
	let drops = 0;
	return {
		setActive: (next, when) => {
			if (next) {
				parkedAt = null;
				answersLeft = MICRO_WIDGET_PARKED_ANSWERS;
				drops = 0;
			} else {
				parkedAt ??= when;
			}
		},
		posted: (type, when) => {
			if (STARTS.has(type))
				startedUntil = when + MICRO_WIDGET_PARKED_FOLLOW_UP_MS;
			else if (ANSWERS.has(type))
				answeredUntil = when + MICRO_WIDGET_PARKED_FOLLOW_UP_MS;
		},
		admit: (when) => {
			if (
				parkedAt === null ||
				when - parkedAt < MICRO_WIDGET_PARKED_FOLLOW_UP_MS ||
				when < startedUntil
			)
				return true;
			if (when >= answeredUntil || answersLeft === 0) return false;
			answersLeft -= 1;
			return true;
		},
		dropped: () => {
			drops += 1;
			return drops === 1;
		},
	};
}
