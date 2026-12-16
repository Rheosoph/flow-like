"use client";

import {
	type ReactNode,
	createContext,
	useCallback,
	useContext,
	useEffect,
	useMemo,
	useState,
} from "react";
import { readInterfaceApproval } from "../lib/interface-approval";
import { useBackend } from "./backend-state";

interface InterfaceApproval {
	appId: string;
	/** Undefined until the hub answers. A widget must not prompt while this is pending. */
	approved: boolean | undefined;
	request?: () => void;
}

export const InterfaceApprovalContext = createContext<InterfaceApproval | null>(
	null,
);

export function useInterfaceApproval(appId: string | null | undefined) {
	const scope = useContext(InterfaceApprovalContext);
	const matching = scope && appId === scope.appId ? scope : null;
	useEffect(() => {
		if (matching?.approved === undefined) matching?.request?.();
	}, [matching]);
	return matching ? matching.approved : false;
}

/** Share one decision across the widgets of a running interface, including its dialogs. */
export function InterfaceApprovalProvider({
	appId,
	scope,
	online,
	children,
}: {
	appId: string;
	scope: string;
	online: boolean;
	children: ReactNode;
}) {
	const backend = useBackend();
	const target = useMemo(
		() => ({ backend, appId, scope, online }),
		[backend, appId, scope, online],
	);
	// Most interfaces never mount a package widget.
	const [requested, setRequested] = useState<typeof target>();
	const request = useCallback(() => setRequested(target), [target]);
	const [result, setResult] = useState<{
		target: typeof target;
		approved: boolean;
	}>();
	useEffect(() => {
		if (!target.online || requested !== target) return;
		let active = true;
		let pending = false;
		const refresh = async () => {
			if (pending) return;
			pending = true;
			const approved = await readInterfaceApproval(
				target.backend,
				target.appId,
			);
			pending = false;
			if (active) setResult({ target, approved });
		};
		void refresh();
		window.addEventListener("focus", refresh);
		return () => {
			active = false;
			window.removeEventListener("focus", refresh);
		};
	}, [target, requested]);

	const approved = !online
		? false
		: result?.target === target
			? result.approved
			: undefined;
	const value = useMemo(
		() => ({ appId, approved, request }),
		[appId, approved, request],
	);
	return (
		<InterfaceApprovalContext.Provider value={value}>
			{children}
		</InterfaceApprovalContext.Provider>
	);
}
