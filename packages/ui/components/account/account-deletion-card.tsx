"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Loader2, Trash2 } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import { apiErrorMessage } from "../../lib/api-error";
import { useBackend } from "../../state/backend-state";
import type { IAccountDeletionStatus } from "../../state/backend-state/user-state";
import { Alert, AlertDescription } from "../ui/alert";
import { Button } from "../ui/button";
import {
	Card,
	CardContent,
	CardDescription,
	CardHeader,
	CardTitle,
} from "../ui/card";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../ui/dialog";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import {
	ACCOUNT_DELETION_QUERY_KEY,
	formatDeletionDate,
	parseOwnershipTransferApps,
} from "./account-deletion-banner";

export function AccountDeletionCard() {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const client = useQueryClient();
	const [dialogOpen, setDialogOpen] = useState(false);
	const [confirmation, setConfirmation] = useState("");
	const [submitting, setSubmitting] = useState(false);
	const [blockingApps, setBlockingApps] = useState<string[] | null>(null);
	const [requestError, setRequestError] = useState("");

	const deletion = useQuery<IAccountDeletionStatus>({
		queryKey: ACCOUNT_DELETION_QUERY_KEY,
		queryFn: () => backend.userState.getAccountDeletion(),
		retry: false,
	});

	const status = deletion.data;
	const scheduled = Boolean(status?.scheduled);
	const scheduledDate = formatDeletionDate(status?.scheduled_for ?? null);

	function openDialog() {
		setConfirmation("");
		setBlockingApps(null);
		setRequestError("");
		setDialogOpen(true);
	}

	async function handleRequestDeletion() {
		if (confirmation !== "DELETE" || submitting) return;
		setSubmitting(true);
		setBlockingApps(null);
		setRequestError("");
		try {
			const updated = await backend.userState.requestAccountDeletion();
			client.setQueryData(ACCOUNT_DELETION_QUERY_KEY, updated);
			await client.invalidateQueries({ queryKey: ACCOUNT_DELETION_QUERY_KEY });
			setDialogOpen(false);
			toast.success(
				t(
					"accountDeletionScheduled",
					"Your account is scheduled for deletion. You have 30 days to restore it.",
				),
			);
		} catch (error) {
			const apps = parseOwnershipTransferApps(error);
			if (apps) {
				setBlockingApps(apps);
			} else {
				setRequestError(
					apiErrorMessage(
						error,
						t(
							"accountDeletionRequestFailed",
							"Could not schedule account deletion. Try again.",
						),
					),
				);
			}
		} finally {
			setSubmitting(false);
		}
	}

	async function handleRestore() {
		if (submitting) return;
		setSubmitting(true);
		setRequestError("");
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
			setSubmitting(false);
		}
	}

	return (
		<>
			<Card className="border-destructive/30">
				<CardHeader>
					<CardTitle className="flex items-center gap-2 text-destructive">
						<Trash2 className="size-5" />
						{t("accountDeleteTitle", "Delete account")}
					</CardTitle>
					<CardDescription>
						{scheduled
							? t(
									"accountDeletionScheduledDesc",
									"Your account is deactivated and scheduled for permanent deletion.",
								)
							: t(
									"accountDeleteDesc",
									"Schedule permanent deletion of your Flow-Like account and cloud data after a 30-day restore window.",
								)}
					</CardDescription>
				</CardHeader>
				<CardContent className="space-y-4">
					{deletion.isLoading ? (
						<p className="text-sm text-muted-foreground">
							{t("loading", "Loading...")}
						</p>
					) : scheduled ? (
						<div className="space-y-3">
							<Alert variant="destructive">
								<AlertTriangle className="size-4" />
								<AlertDescription>
									{scheduledDate
										? t(
												"accountDeletionScheduledOn",
												"Scheduled for permanent deletion on {{date}}. Automated Events are paused, and restoring your account requires turning Events back on manually.",
												{ date: scheduledDate },
											)
										: t(
												"accountDeletionInProgress",
												"Account deletion is in progress.",
											)}
								</AlertDescription>
							</Alert>
							{status?.restorable && (
								<Button
									variant="outline"
									disabled={submitting}
									onClick={() => void handleRestore()}
								>
									{submitting && (
										<Loader2 className="mr-2 size-4 animate-spin" />
									)}
									{t("accountRestore", "Restore account")}
								</Button>
							)}
						</div>
					) : (
						<div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
							<p className="text-sm text-muted-foreground">
								{t(
									"accountDeleteHint",
									"You can restore your account within 30 days by signing back in.",
								)}
							</p>
							<Button
								variant="destructive"
								size="sm"
								className="w-fit shrink-0"
								onClick={openDialog}
							>
								{t("accountDeleteTitle", "Delete account")}
							</Button>
						</div>
					)}
				</CardContent>
			</Card>

			<Dialog open={dialogOpen} onOpenChange={setDialogOpen}>
				<DialogContent className="sm:max-w-lg">
					<DialogHeader>
						<DialogTitle>
							{t("accountDeleteConfirmTitle", "Delete your Flow-Like account?")}
						</DialogTitle>
						<DialogDescription>
							{t(
								"accountDeleteConfirmDesc",
								"Your account enters a 30-day restore window before permanent deletion.",
							)}
						</DialogDescription>
					</DialogHeader>
					<div className="space-y-3 text-sm text-muted-foreground">
						<ul className="list-disc space-y-1.5 pl-5">
							<li>
								{t(
									"accountDeleteBulletGrace",
									"Your account is deactivated right away, and you have 30 days to sign back in and restore it.",
								)}
							</li>
							<li>
								{t(
									"accountDeleteBulletRemoved",
									"After 30 days, your account, profile, solo-owned apps, bot workspaces, user files, push tokens, and login are permanently deleted.",
								)}
							</li>
							<li>
								{t(
									"accountDeleteBulletKept",
									"Billing and tax records required by law, messages already sent to other people, shared app audit logs, and issued certificates are kept.",
								)}
							</li>
							<li>
								{t(
									"accountDeleteBulletBilling",
									"Any active subscription is set to cancel at the end of the current billing period, and automated Events pause.",
								)}
							</li>
						</ul>

						{blockingApps && blockingApps.length > 0 && (
							<Alert variant="destructive">
								<AlertTriangle className="size-4" />
								<AlertDescription className="space-y-1.5">
									<p className="font-medium">
										{t(
											"accountDeleteOwnershipRequired",
											"Transfer ownership or delete these shared apps first:",
										)}
									</p>
									<ul className="list-disc pl-5">
										{blockingApps.map((appName) => (
											<li key={appName}>{appName}</li>
										))}
									</ul>
								</AlertDescription>
							</Alert>
						)}

						{requestError && (
							<Alert variant="destructive">
								<AlertTriangle className="size-4" />
								<AlertDescription>{requestError}</AlertDescription>
							</Alert>
						)}

						<div className="space-y-2 pt-1">
							<Label htmlFor="delete-account-confirmation">
								{t(
									"accountDeleteTypeLabel",
									"Type DELETE to schedule deletion",
								)}
							</Label>
							<Input
								id="delete-account-confirmation"
								value={confirmation}
								onChange={(event) => setConfirmation(event.target.value)}
								placeholder="DELETE"
								autoComplete="off"
							/>
						</div>
					</div>
					<DialogFooter>
						<Button
							variant="outline"
							disabled={submitting}
							onClick={() => setDialogOpen(false)}
						>
							{t("cancel", "Cancel")}
						</Button>
						<Button
							variant="destructive"
							disabled={confirmation !== "DELETE" || submitting}
							onClick={() => void handleRequestDeletion()}
						>
							{submitting && <Loader2 className="mr-2 size-4 animate-spin" />}
							{t("accountDeleteConfirmButton", "Schedule deletion")}
						</Button>
					</DialogFooter>
				</DialogContent>
			</Dialog>
		</>
	);
}
