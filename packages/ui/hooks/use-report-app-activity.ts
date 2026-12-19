import { useCallback } from "react";
import { useBackend } from "../state/backend-state";

const STORAGE_PREFIX = "flow-like:app-activity:v1:";
export const ACTIVITY_THROTTLE_MS = 6 * 60 * 60 * 1000;

/** Whether `appId` was last reported at `lastReportedAt` long enough ago to report again. */
export function shouldReportActivity(
	lastReportedAt: number | null,
	now: number,
): boolean {
	return (
		lastReportedAt === null ||
		!Number.isFinite(lastReportedAt) ||
		now - lastReportedAt >= ACTIVITY_THROTTLE_MS ||
		now < lastReportedAt
	);
}

function readLastReported(appId: string): number | null {
	try {
		const raw = localStorage.getItem(STORAGE_PREFIX + appId);
		return raw === null ? null : Number(raw);
	} catch {
		return null;
	}
}

/** Tells the hub a person opened an app, at most once per app every 6 hours. Never throws. */
export function useReportAppActivity(): (appId: string) => void {
	const backend = useBackend();
	return useCallback(
		(appId: string) => {
			if (!appId || !backend.appState.recordAppActivity) return;
			const now = Date.now();
			if (!shouldReportActivity(readLastReported(appId), now)) return;
			try {
				localStorage.setItem(STORAGE_PREFIX + appId, String(now));
			} catch {
				// storage unavailable: the hub still dedupes per replica
			}
			void backend.appState.recordAppActivity(appId).catch(() => {
				try {
					localStorage.removeItem(STORAGE_PREFIX + appId);
				} catch {
					// ignore
				}
			});
		},
		[backend.appState],
	);
}
