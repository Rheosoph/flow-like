"use client";

import { useTranslation } from "@flow-like/locales";
import { ChevronDown } from "lucide-react";
import {
	type KeyboardEvent,
	useCallback,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { cn } from "../../../../lib/utils";
import { Button } from "../../../ui/button";
import { Checkbox } from "../../../ui/checkbox";
import {
	Collapsible,
	CollapsibleContent,
	CollapsibleTrigger,
} from "../../../ui/collapsible";
import { Label } from "../../../ui/label";
import { Textarea } from "../../../ui/textarea";
import { useGovDecision } from "./api";
import { StatusChip } from "./chips";
import { ModelApprovalEditor } from "./models-editor";
import { isOnHold, useCheckCopy, useReasonLabel } from "./reviews-copy";
import {
	GOV_REASONS,
	type GovCheck,
	type GovOutcome,
	type GovReason,
	type GovReviewDetail,
	type GovReviewKind,
} from "./types";

type PickedOutcome = Exclude<GovOutcome, "hold">;

const OUTCOMES: readonly PickedOutcome[] = ["approve", "send_back", "reject"];

const OUTCOME_CARD: Record<PickedOutcome, string> = {
	approve: "border-good bg-good-bg ring-1 ring-good",
	send_back: "border-warning bg-warning-bg ring-1 ring-warning",
	reject: "border-critical bg-critical-bg ring-1 ring-critical",
};

const OUTCOME_SUBMIT: Record<PickedOutcome, string> = {
	approve: "bg-good-solid hover:bg-good-solid/90",
	send_back: "bg-warning-solid hover:bg-warning-solid/90",
	reject: "bg-critical-solid hover:bg-critical-solid/90",
};

function needsReasons(outcome: GovOutcome) {
	return outcome === "send_back" || outcome === "reject";
}

/** The right column: checks, the reviewer's own judgement and the decision. */
export function ReviewDecisionPanel({
	detail,
	onDecided,
}: {
	detail: GovReviewDetail;
	onDecided: () => void;
}) {
	if (detail.item.kind === "model") {
		return <ModelDecision detail={detail} onDecided={onDecided} />;
	}
	return (
		<DecisionForm key={detail.item.id} detail={detail} onDecided={onDecided} />
	);
}

function ModelDecision({
	detail,
	onDecided,
}: { detail: GovReviewDetail; onDecided: () => void }) {
	const { t } = useTranslation("admin");
	if (!detail.model) {
		return (
			<p className="text-sm text-muted-foreground">
				{t(
					"govReviewsModelGone",
					"This model is no longer listed. Nothing is left to decide.",
				)}
			</p>
		);
	}
	return <ModelApprovalEditor model={detail.model} onSaved={onDecided} />;
}

function DecisionForm({
	detail,
	onDecided,
}: { detail: GovReviewDetail; onDecided: () => void }) {
	const { t } = useTranslation("admin");
	const noteId = useId();
	const { item } = detail;
	const decision = useGovDecision(item.id);
	const failing = useMemo(
		() => detail.checks.filter((check) => !check.passed),
		[detail.checks],
	);
	const passing = useMemo(
		() => detail.checks.filter((check) => check.passed),
		[detail.checks],
	);
	const [outcome, setOutcome] = useState<PickedOutcome>(
		failing.length > 0 ? "send_back" : "approve",
	);
	const [reasons, setReasons] = useState<GovReason[]>([]);
	const [note, setNote] = useState("");
	const [missingReason, setMissingReason] = useState(false);

	const withReasons = needsReasons(outcome);

	const toggleReason = useCallback((reason: GovReason) => {
		setMissingReason(false);
		setReasons((current) =>
			current.includes(reason)
				? current.filter((r) => r !== reason)
				: [...current, reason],
		);
	}, []);

	const decide = useCallback(
		(chosen: GovOutcome) => {
			const message = withReasons ? note.trim() : "";
			if (
				needsReasons(chosen) &&
				reasons.length === 0 &&
				message.length === 0
			) {
				setMissingReason(true);
				return;
			}
			decision.mutate(
				{
					outcome: chosen,
					reasons: withReasons ? reasons : [],
					message: message.length > 0 ? message : null,
				},
				{
					onSuccess: () => {
						toast.success(
							{
								approve: t("govReviewsApproved", "Approved"),
								send_back: t("govReviewsSentBack", "Sent back to the owner"),
								reject: t("govReviewsRejected", "Rejected"),
								hold: t("govReviewsHeld", "Put on hold"),
							}[chosen],
						);
						onDecided();
					},
				},
			);
		},
		[withReasons, note, reasons, decision, onDecided, t],
	);

	const submitLabel = {
		approve:
			item.kind === "assessment"
				? t("govReviewsSubmitApproveAssessment", "Approve the assessment")
				: t("govReviewsSubmitApprove", "Approve and publish"),
		send_back: t("govReviewsSubmitSendBack", "Send back to owner"),
		reject: t("govReviewsSubmitReject", "Reject"),
	}[outcome];

	return (
		<div className="flex flex-col gap-5">
			<div>
				<h2 className="text-[15px] font-semibold">
					{t("govReviewsChecks", "Checks")}
				</h2>
				<ChecksList failing={failing} passing={passing} />
				<Judgement kind={item.kind} />
			</div>

			<OutcomePicker kind={item.kind} value={outcome} onChange={setOutcome} />

			{withReasons ? (
				<fieldset className="m-0 border-0 p-0">
					<legend className="mb-2 text-sm font-semibold">
						{t("govReviewsWhatChanges", "What needs to change")}
					</legend>
					<ReasonPills selected={reasons} onToggle={toggleReason} />
					<Label
						htmlFor={noteId}
						className="mt-3 mb-1.5 block text-xs font-normal text-muted-foreground"
					>
						{t("govReviewsNoteToOwner", "Note to the owner")}
					</Label>
					<Textarea
						id={noteId}
						rows={3}
						value={note}
						aria-invalid={missingReason || undefined}
						onChange={(event) => {
							setMissingReason(false);
							setNote(event.target.value);
						}}
					/>
					{missingReason ? (
						<p role="alert" className="mt-1.5 text-xs text-critical">
							{t(
								"govReviewsReasonRequired",
								"Pick what needs to change or write a note.",
							)}
						</p>
					) : null}
				</fieldset>
			) : null}

			<div className="flex flex-col gap-2">
				{decision.error ? (
					<p
						role="alert"
						className="rounded-lg border border-critical-line bg-critical-bg px-3 py-2 text-sm text-critical"
					>
						{decision.error.message ||
							t("govReviewsDecisionFailed", "The decision could not be saved.")}
					</p>
				) : null}
				<Button
					type="button"
					onClick={() => decide(outcome)}
					disabled={decision.isPending}
					className={cn(
						"h-11 text-sm font-semibold text-white",
						OUTCOME_SUBMIT[outcome],
					)}
				>
					{decision.isPending ? t("govReviewsSaving", "Saving…") : submitLabel}
				</Button>
				{item.kind === "publication" && detail.assessment ? (
					<p className="text-xs leading-relaxed text-muted-foreground">
						{t(
							"govReviewsSameDecision",
							"The EU AI Act assessment gets the same decision.",
						)}
					</p>
				) : null}
			</div>

			{isOnHold(item.status) ? null : (
				<div>
					<Button
						type="button"
						variant="link"
						size="sm"
						className="h-auto px-0"
						disabled={decision.isPending}
						onClick={() => decide("hold")}
					>
						{t("govReviewsPutOnHold", "Put on hold")}
					</Button>
				</div>
			)}
		</div>
	);
}

function CheckRow({ check, passed }: { check: GovCheck; passed: boolean }) {
	const { t } = useTranslation("admin");
	const checkText = useCheckCopy();
	return (
		<li className="flex items-start gap-2.5 text-sm leading-snug">
			<StatusChip tone={passed ? "ok" : "blocking"} className="shrink-0">
				{passed
					? t("govReviewsPasses", "Passes")
					: t("govReviewsFails", "Fails")}
			</StatusChip>
			<span className="pt-0.5">{checkText(check.id)}</span>
		</li>
	);
}

function ChecksList({
	failing,
	passing,
}: { failing: GovCheck[]; passing: GovCheck[] }) {
	const { t } = useTranslation("admin");
	const [open, setOpen] = useState(false);
	if (failing.length === 0 && passing.length === 0) {
		return (
			<p className="mt-3 text-sm text-muted-foreground">
				{t("govReviewsNoChecks", "No automatic checks for this review.")}
			</p>
		);
	}
	return (
		<div className="mt-3 flex flex-col gap-2">
			{failing.length > 0 ? (
				<ul className="m-0 flex list-none flex-col gap-2 p-0">
					{failing.map((check) => (
						<CheckRow key={check.id} check={check} passed={false} />
					))}
				</ul>
			) : null}
			{passing.length > 0 ? (
				<Collapsible open={open} onOpenChange={setOpen}>
					<CollapsibleTrigger asChild>
						<button
							type="button"
							className="flex items-center gap-2.5 text-left text-sm hover:text-primary"
						>
							<StatusChip tone="ok" className="shrink-0">
								{t("govReviewsPasses", "Passes")}
							</StatusChip>
							<span>
								{failing.length > 0
									? t(
											"govReviewsMorePassing",
											"{{count}} more automatic checks",
											{
												count: passing.length,
											},
										)
									: t(
											"govReviewsAllPassing",
											"All {{count}} automatic checks",
											{
												count: passing.length,
											},
										)}
							</span>
							<ChevronDown
								aria-hidden="true"
								className={cn(
									"size-4 shrink-0 transition-transform",
									open && "rotate-180",
								)}
							/>
						</button>
					</CollapsibleTrigger>
					<CollapsibleContent>
						<ul className="m-0 mt-2 flex list-none flex-col gap-2 p-0">
							{passing.map((check) => (
								<CheckRow key={check.id} check={check} passed />
							))}
						</ul>
					</CollapsibleContent>
				</Collapsible>
			) : null}
		</div>
	);
}

function Judgement({ kind }: { kind: GovReviewKind }) {
	const { t } = useTranslation("admin");
	const baseId = useId();
	const [ticked, setTicked] = useState<Record<string, boolean>>({});
	const items = [
		{
			id: "answers",
			label: t(
				"govReviewsJudgeAnswers",
				"The owner’s answers match the boards",
			),
		},
		...(kind === "assessment"
			? []
			: [
					{
						id: "listing",
						label: t(
							"govReviewsJudgeListing",
							"The store listing is fit for the audience",
						),
					},
				]),
	];
	return (
		<div className="mt-4">
			<div className="mb-1 text-sm font-semibold">
				{t("govReviewsJudgement", "Your judgement")}
			</div>
			{items.map((entry) => {
				const id = `${baseId}-${entry.id}`;
				return (
					<div key={entry.id} className="flex items-start gap-2.5 py-1">
						<Checkbox
							id={id}
							className="mt-0.5"
							checked={!!ticked[entry.id]}
							onCheckedChange={(checked) =>
								setTicked((current) => ({
									...current,
									[entry.id]: checked === true,
								}))
							}
						/>
						<Label htmlFor={id} className="text-sm leading-snug font-normal">
							{entry.label}
						</Label>
					</div>
				);
			})}
			<p className="mt-1 text-xs text-muted-foreground">
				{t("govReviewsJudgeLocal", "Only for you, not saved.")}
			</p>
		</div>
	);
}

function OutcomePicker({
	kind,
	value,
	onChange,
}: {
	kind: GovReviewKind;
	value: PickedOutcome;
	onChange: (outcome: PickedOutcome) => void;
}) {
	const { t } = useTranslation("admin");
	const refs = useRef<(HTMLButtonElement | null)[]>([]);
	const copy: Record<PickedOutcome, { label: string; description: string }> = {
		approve: {
			label: t("govReviewsApprove", "Approve"),
			description:
				kind === "assessment"
					? t("govReviewsApproveAssessment", "Mark the assessment approved")
					: t("govReviewsApprovePublish", "Publish now"),
		},
		send_back: {
			label: t("govReviewsSendBack", "Send back"),
			description: t(
				"govReviewsSendBackHelp",
				"The owner fixes it and sends it again",
			),
		},
		reject: {
			label: t("govReviewsReject", "Reject"),
			description: t(
				"govReviewsRejectHelp",
				"Closed; the owner starts a new request",
			),
		},
	};

	const handleKey = (
		event: KeyboardEvent<HTMLButtonElement>,
		index: number,
	) => {
		const step =
			event.key === "ArrowDown" || event.key === "ArrowRight"
				? 1
				: event.key === "ArrowUp" || event.key === "ArrowLeft"
					? -1
					: 0;
		if (step === 0) return;
		event.preventDefault();
		const next = (index + step + OUTCOMES.length) % OUTCOMES.length;
		onChange(OUTCOMES[next]);
		refs.current[next]?.focus();
	};

	return (
		<div
			role="radiogroup"
			aria-label={t("govReviewsOutcome", "Decision")}
			className="flex flex-col gap-2"
		>
			{OUTCOMES.map((outcome, index) => {
				const on = outcome === value;
				return (
					<button
						key={outcome}
						ref={(node) => {
							refs.current[index] = node;
						}}
						type="button"
						// biome-ignore lint/a11y/useSemanticElements: a roving radiogroup of buttons, styled as cards
						role="radio"
						aria-checked={on}
						tabIndex={on ? 0 : -1}
						onClick={() => onChange(outcome)}
						onKeyDown={(event) => handleKey(event, index)}
						className={cn(
							"w-full rounded-lg border px-3.5 py-2.5 text-left text-sm font-semibold transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
							on ? OUTCOME_CARD[outcome] : "bg-background hover:bg-muted/50",
						)}
					>
						{copy[outcome].label}
						<span className="mt-0.5 block text-xs font-normal opacity-80">
							{copy[outcome].description}
						</span>
					</button>
				);
			})}
		</div>
	);
}

function ReasonPills({
	selected,
	onToggle,
}: {
	selected: GovReason[];
	onToggle: (reason: GovReason) => void;
}) {
	const reasonLabel = useReasonLabel();
	return (
		<div className="flex flex-wrap gap-1.5">
			{GOV_REASONS.map((reason) => {
				const on = selected.includes(reason);
				return (
					<button
						key={reason}
						type="button"
						aria-pressed={on}
						onClick={() => onToggle(reason)}
						className={cn(
							"h-7 rounded-full border bg-background px-2.5 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
							on &&
								"border-warning-line bg-warning-bg text-warning hover:text-warning",
						)}
					>
						{reasonLabel(reason)}
					</button>
				);
			})}
		</div>
	);
}
