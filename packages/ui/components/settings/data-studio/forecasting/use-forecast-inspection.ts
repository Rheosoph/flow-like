import { useCallback, useEffect, useRef, useState } from "react";
import type {
	IQueryState,
	StudioForecastInspectPayload,
	StudioForecastInspection,
} from "../../../../state/backend-state/query-state";

export const INSPECTION_DEBOUNCE_MS = 400;

export type ForecastInspectionState =
	| { status: "idle" }
	| { status: "checking" }
	| { status: "unavailable" }
	| { status: "done"; inspection: StudioForecastInspection };

type Settled =
	| { key: string; failed: true }
	| { key: string; failed: false; inspection: StudioForecastInspection };

/**
 * Debounced, latest-wins dry run of the forecast mapping. Results are tied to
 * the request they answered, so a new mapping never shows the old findings.
 */
export function useForecastInspection({
	enabled,
	appId,
	userScoped,
	queryState,
	payload,
}: {
	enabled: boolean;
	appId: string;
	userScoped: boolean;
	queryState: Pick<IQueryState, "inspectForecast">;
	payload: StudioForecastInspectPayload;
}): ForecastInspectionState & { recheck: () => void } {
	const [nonce, setNonce] = useState(0);
	const [settled, setSettled] = useState<Settled | null>(null);
	const everFailed = useRef(false);
	const immediate = useRef(false);
	const payloadRef = useRef(payload);
	payloadRef.current = payload;
	const key = `${nonce}:${appId}:${userScoped}:${JSON.stringify(payload)}`;

	useEffect(() => {
		if (!enabled) return;
		const wait = immediate.current ? 0 : INSPECTION_DEBOUNCE_MS;
		immediate.current = false;
		let cancelled = false;
		const timer = setTimeout(async () => {
			try {
				const inspection = await queryState.inspectForecast(
					appId,
					payloadRef.current,
					userScoped,
				);
				if (cancelled) return;
				everFailed.current = false;
				setSettled({ key, failed: false, inspection });
			} catch {
				if (cancelled) return;
				everFailed.current = true;
				setSettled({ key, failed: true });
			}
		}, wait);
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	}, [enabled, key, appId, userScoped, queryState]);

	const recheck = useCallback(() => {
		immediate.current = true;
		setNonce((value) => value + 1);
	}, []);

	let state: ForecastInspectionState;
	if (!enabled) state = { status: "idle" };
	else if (settled?.key !== key)
		state = everFailed.current
			? { status: "unavailable" }
			: { status: "checking" };
	else if (settled.failed) state = { status: "unavailable" };
	else state = { status: "done", inspection: settled.inspection };
	return { ...state, recheck };
}
