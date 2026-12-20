"use client";

import { useTranslation } from "@flow-like/locales";
import { type FormEvent, useId, useMemo, useState } from "react";
import { toast } from "sonner";
import type {
	IAcceptanceKind,
	IAssessmentFinding,
} from "../../../../lib/board-assessment";
import { Button } from "../../../ui/button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../../../ui/dialog";
import { Input } from "../../../ui/input";
import { Label } from "../../../ui/label";
import { Textarea } from "../../../ui/textarea";
import { useGovAcceptFinding } from "./api";
import {
	type AcceptanceProblem,
	acceptanceBody,
	checkAcceptance,
	earliestExpiry,
} from "./finding-acceptance";
import { useFindingsCopy } from "./findings-copy";

export interface AcceptanceTarget {
	boardId: string;
	boardName: string;
	finding: IAssessmentFinding;
	kind: IAcceptanceKind;
}

export function FindingAcceptanceDialog({
	appId,
	target,
	onClose,
}: {
	appId: string;
	target: AcceptanceTarget | null;
	onClose: () => void;
}) {
	return (
		<Dialog
			open={!!target}
			onOpenChange={(open) => {
				if (!open) onClose();
			}}
		>
			<DialogContent className="sm:max-w-lg">
				{target ? (
					<AcceptanceForm
						key={`${target.boardId}:${target.finding.fingerprint}:${target.kind}`}
						appId={appId}
						target={target}
						onClose={onClose}
					/>
				) : null}
			</DialogContent>
		</Dialog>
	);
}

function useKindCopy(kind: IAcceptanceKind) {
	const { t } = useTranslation("admin");
	return kind === "false_positive"
		? {
				title: t("govFindingFalsePositiveTitle", "Mark as false positive?"),
				hint: t(
					"govFindingFalsePositiveHint",
					"Use this when the check is wrong about this board. The finding leaves the grade, and the mark shows where the check needs tuning.",
				),
				submit: t("govFindingMarkFalsePositive", "Mark as false positive"),
				done: t("govFindingMarkedFalsePositive", "Marked as false positive"),
			}
		: {
				title: t("govFindingAcceptTitle", "Accept this risk?"),
				hint: t(
					"govFindingAcceptHint",
					"The finding stays on record but no longer counts toward the board’s grade or raises an issue.",
				),
				submit: t("govFindingAcceptRisk", "Accept risk"),
				done: t("govFindingKindAcceptedRisk", "Risk accepted"),
			};
}

function AcceptanceForm({
	appId,
	target,
	onClose,
}: {
	appId: string;
	target: AcceptanceTarget;
	onClose: () => void;
}) {
	const { t } = useTranslation("admin");
	const id = useId();
	const copy = useFindingsCopy();
	const kindCopy = useKindCopy(target.kind);
	const accept = useGovAcceptFinding(appId);
	const [reason, setReason] = useState("");
	const [expiresOn, setExpiresOn] = useState("");
	const [problems, setProblems] = useState<AcceptanceProblem[]>([]);
	const earliest = useMemo(() => earliestExpiry(new Date()), []);
	const title = copy.title(target.finding.rule);

	const submit = (event: FormEvent) => {
		event.preventDefault();
		const check = checkAcceptance({ reason, expiresOn }, new Date());
		setProblems(check.problems);
		if (check.problems.length > 0) return;
		accept.mutate(
			acceptanceBody(target.boardId, target.finding, target.kind, check),
			{
				onSuccess: () => {
					toast.success(kindCopy.done);
					onClose();
				},
			},
		);
	};

	const reasonMissing = problems.includes("reason");
	const expiryInvalid = problems.includes("expiry");

	return (
		<form onSubmit={submit} noValidate className="flex flex-col gap-4">
			<DialogHeader>
				<DialogTitle>{kindCopy.title}</DialogTitle>
				<DialogDescription>
					{t("govFindingOnBoard", "{{finding}} in “{{board}}”", {
						finding: title,
						board: target.boardName,
					})}
				</DialogDescription>
			</DialogHeader>
			<p className="text-sm leading-relaxed text-muted-foreground">
				{kindCopy.hint}
			</p>
			<div className="flex flex-col gap-1.5">
				<Label htmlFor={`${id}-reason`}>
					{t("govFindingReason", "Reason")}
				</Label>
				<Textarea
					id={`${id}-reason`}
					rows={3}
					value={reason}
					required
					aria-invalid={reasonMissing || undefined}
					aria-describedby={reasonMissing ? `${id}-reason-error` : undefined}
					placeholder={t(
						"govFindingReasonPlaceholder",
						"Why is this acceptable, or why is the check wrong here?",
					)}
					onChange={(event) => {
						setProblems((current) => current.filter((p) => p !== "reason"));
						setReason(event.target.value);
					}}
				/>
				{reasonMissing ? (
					<p
						id={`${id}-reason-error`}
						role="alert"
						className="text-xs text-critical"
					>
						{t("govFindingReasonRequired", "Write down the reason.")}
					</p>
				) : null}
			</div>
			<div className="flex flex-col gap-1.5">
				<Label htmlFor={`${id}-expiry`}>
					{t("govFindingExpiry", "Ends on (optional)")}
				</Label>
				<Input
					id={`${id}-expiry`}
					type="date"
					min={earliest}
					value={expiresOn}
					aria-invalid={expiryInvalid || undefined}
					aria-describedby={`${id}-expiry-hint`}
					onChange={(event) => {
						setProblems((current) => current.filter((p) => p !== "expiry"));
						setExpiresOn(event.target.value);
					}}
					className="w-fit"
				/>
				<p
					id={`${id}-expiry-hint`}
					role={expiryInvalid ? "alert" : undefined}
					className={
						expiryInvalid
							? "text-xs text-critical"
							: "text-xs text-muted-foreground"
					}
				>
					{expiryInvalid
						? t("govFindingExpiryInvalid", "Pick a day after today.")
						: t(
								"govFindingExpiryHint",
								"Leave empty to keep it until someone revokes it.",
							)}
				</p>
			</div>
			{accept.error ? (
				<p
					role="alert"
					className="rounded-lg border border-critical-line bg-critical-bg px-3 py-2 text-sm text-critical"
				>
					{accept.error.message ||
						t("govFindingSaveFailed", "This couldn’t be saved. Try again.")}
				</p>
			) : null}
			<DialogFooter>
				<Button type="button" variant="outline" onClick={onClose}>
					{t("cancel", "Cancel")}
				</Button>
				<Button type="submit" disabled={accept.isPending}>
					{accept.isPending
						? t("govReviewsSaving", "Saving…")
						: kindCopy.submit}
				</Button>
			</DialogFooter>
		</form>
	);
}
