"use client";

import { create } from "zustand";
import { isUpgradeRequiredError } from "../lib/api-error";
import { type QuotaDetail, isScopedUsageLimit } from "../lib/quota";

export type UpgradeReason =
	| "project-limit"
	| "model-tier"
	| "storage"
	| "executions"
	| "runtime"
	| "concurrency"
	| "ai-budget"
	| "ai-calls"
	| "cron-interval"
	| "generic";

export interface UpgradeDialogTrigger {
	reason: UpgradeReason;
	/** Human-readable detail, e.g. the server's plan-limit message. */
	message?: string;
	/** Tier that would unlock the blocked action, when known. */
	requiredTier?: string;
	quota?: QuotaDetail;
}

interface UpgradeDialogState {
	isOpen: boolean;
	trigger?: UpgradeDialogTrigger;
	/**
	 * Mirrors `conversion.enabled` from the hub config; synced by the mounted
	 * GlobalUpgradeDialog. While false, plan-limit errors fall back to plain
	 * toasts instead of the dialog. Scoped usage budgets still show their
	 * administrator contact and reset details.
	 */
	enabled: boolean;
	open: (trigger?: UpgradeDialogTrigger) => void;
	close: () => void;
	setEnabled: (enabled: boolean) => void;
}

/**
 * Global upgrade/conversion dialog. Opened whenever the user runs into a plan
 * limit (project quota, restricted model tier, ...) so the moment of friction
 * becomes an upgrade opportunity instead of a dead end.
 */
export const useUpgradeDialogStore = create<UpgradeDialogState>((set) => ({
	isOpen: false,
	trigger: undefined,
	enabled: true,
	open: (trigger) => set({ isOpen: true, trigger }),
	close: () => set({ isOpen: false }),
	setEnabled: (enabled) => set({ enabled }),
}));

/** Imperative open — usable outside React components. */
export function openUpgradeDialog(trigger?: UpgradeDialogTrigger): void {
	useUpgradeDialogStore.getState().open(trigger);
}

/**
 * Opens the dialog unless the hub disabled the conversion flow. Returns
 * whether it opened, so call sites can fall back to a plain toast.
 */
export function openUpgradeDialogIfEnabled(
	trigger?: UpgradeDialogTrigger,
): boolean {
	const store = useUpgradeDialogStore.getState();
	if (!store.enabled && !isScopedUsageLimit(trigger?.quota)) return false;
	store.open(trigger);
	return true;
}

/**
 * Routes a plan-limit rejection (HTTP 402 / PAYMENT_REQUIRED) into the upgrade
 * dialog. Returns true when the error was consumed; callers keep their normal
 * error handling for everything else (and for hubs with conversion disabled).
 */
export function handleUpgradeRequiredError(
	error: unknown,
	reason: UpgradeReason = "generic",
): boolean {
	if (!isUpgradeRequiredError(error)) return false;
	const store = useUpgradeDialogStore.getState();
	if (!store.enabled && !isScopedUsageLimit(error.quota)) return false;
	const quotaReasons: Record<string, UpgradeReason> = {
		cloud_runtime_ms: "runtime",
		concurrent_cloud_executions: "concurrency",
		cloud_starts: "executions",
		hosted_ai_cost_micros: "ai-budget",
		hosted_ai_calls: "ai-calls",
		cron_interval: "cron-interval",
		hosted_model_access: "model-tier",
		storage_bytes: "storage",
		projects: "project-limit",
		project_count: "project-limit",
	};
	store.open({
		reason: error.quota
			? (quotaReasons[error.quota.resource] ?? reason)
			: reason,
		message: error.serverMessage ?? error.message,
		quota: error.quota,
		requiredTier: error.quota?.requiredModelTier,
	});
	return true;
}
