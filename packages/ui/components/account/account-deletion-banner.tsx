"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Loader2 } from "lucide-react";
import { useContext, useState } from "react";
import { AuthContext } from "react-oidc-context";
import { toast } from "sonner";
import { ApiResponseError, apiErrorMessage } from "../../lib/api-error";
import { useBackend } from "../../state/backend-state";
import type { IAccountDeletionStatus } from "../../state/backend-state/user-state";
import { Button } from "../ui/button";

export const ACCOUNT_DELETION_QUERY_KEY = ["account-deletion"] as const;

export function formatDeletionDate(value: string | null): string {
	if (!value) return "";
	const parsed = new Date(value);
	if (Number.isNaN(parsed.getTime())) return value;
	return parsed.toLocaleDateString(undefined, {
		year: "numeric",
		month: "long",
		day: "numeric",
	});
}

export function parseOwnershipTransferApps(error: unknown): string[] | null {
	if (!(error instanceof ApiResponseError)) return null;
	if (error.code !== "OWNERSHIP_TRANSFER_REQUIRED") return null;
	const msg = error.serverMessage;
	const colonIdx = msg.indexOf(":");
	const tail = colonIdx >= 0 ? msg.slice(colonIdx + 1) : msg;
	return tail
		.split(",")
		.map((entry) => entry.trim())
		.filter(Boolean);
}

/**
 * Persistent banner shown across the app while the signed-in account is in its
 * 30-day restorable deletion grace period.
 */
export function AccountDeletionBanner() {
	const { t } = useTranslation("common");
	const signedIn = useContext(AuthContext)?.isAuthenticated ?? false;
	const backend = useBackend();
	const client = useQueryClient();
	const [restoring, setRestoring] = useState(false);

	const deletion = useQuery<IAccountDeletionStatus>({
		queryKey: ACCOUNT_DELETION_QUERY_KEY,
		queryFn: () => backend.userState.getAccountDeletion(),
		enabled: signedIn,
		retry: false,
	});

	if (!signedIn || !deletion.data?.scheduled) {
		return null;
	}

	const dateText = formatDeletionDate(deletion.data.scheduled_for);

	async function handleRestore() {
		setRestoring(true);
		try {
			const updated = await backend.userState.restoreAccount();
			client.setQueryData(ACCOUNT_DELETION_QUERY_KEY, updated);
			await client.invalidateQueries({ queryKey: ACCOUNT_DELETION_QUERY_KEY });
			toast.success(
				t(
					"accountDeletionRestored",
					"Your account has been restored. Any automated Events must be turned back on manually.",
				),
			);
		} catch (error) {
			toast.error(
				apiErrorMessage(
					error,
					t(
						"accountDeletionRestoreFailed",
						"Could not restore your account. Try again.",
					),
				),
			);
		} finally {
			setRestoring(false);
		}
	}

	return (
		<div
			role="alert"
			className="fixed top-3 left-1/2 z-50 flex w-[min(calc(100vw-2rem),42rem)] -translate-x-1/2 items-center justify-between gap-3 rounded-lg border border-destructive/40 bg-background/95 px-4 py-2.5 text-sm shadow-lg backdrop-blur"
		>
			<div className="flex min-w-0 items-center gap-2.5">
				<AlertTriangle className="size-4 shrink-0 text-destructive" />
				<p className="truncate font-medium text-foreground">
					{dateText
						? t(
								"accountDeletionBannerDate",
								"Your account will be deleted on {{date}}.",
								{ date: dateText },
							)
						: t(
								"accountDeletionBannerPending",
								"Your account is scheduled for deletion.",
							)}
				</p>
			</div>
			{deletion.data.restorable && (
				<Button
					size="sm"
					variant="outline"
					className="shrink-0"
					disabled={restoring}
					onClick={() => void handleRestore()}
				>
					{restoring && <Loader2 className="mr-1.5 size-3.5 animate-spin" />}
					{t("accountRestore", "Restore account")}
				</Button>
			)}
		</div>
	);
}
