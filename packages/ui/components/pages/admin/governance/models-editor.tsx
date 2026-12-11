"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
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
import { Label } from "../../../ui/label";
import { Textarea } from "../../../ui/textarea";
import { formatCost } from "../admin-usage-shared";
import { useGovSaveModel } from "./api";
import { ApprovalChip } from "./chips";
import { govHref } from "./links";
import {
	DATA_CLASSES,
	type DataClass,
	type GovModel,
	type ModelApproval,
} from "./types";

type SettableApproval = Exclude<ModelApproval, "needs_review">;

const APPROVAL_CHOICES: readonly SettableApproval[] = [
	"approved",
	"restricted",
	"blocked",
];

export function useDataClassLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(data: DataClass, long = false) =>
			({
				public: t("govDataPublic", "Public"),
				internal: t("govDataInternal", "Internal"),
				personal: t("govDataPersonal", "Personal"),
				sensitive: long
					? t("govDataSensitiveLong", "Sensitive (health, beliefs, biometrics)")
					: t("govDataSensitive", "Sensitive"),
			})[data],
		[t],
	);
}

export function useHostingLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(hosted: boolean) =>
			hosted
				? t("govModelsHosted", "hosted by the provider")
				: t("govModelsSelfHosted", "self-hosted"),
		[t],
	);
}

/** What a model may see, in the words used by the table and the review queue. */
export function useMaySeeLabel() {
	const { t } = useTranslation("admin");
	const dataLabel = useDataClassLabel();
	return useCallback(
		(model: Pick<GovModel, "approval" | "allowedData">) => {
			if (model.approval === "needs_review")
				return t("govModelsNothingYet", "Nothing yet");
			if (model.approval === "blocked") return t("govModelsNothing", "Nothing");
			if (model.allowedData === null) return t("govModelsAnyData", "Any data");
			if (model.allowedData.length === 0)
				return t("govModelsNothingYet", "Nothing yet");
			return DATA_CLASSES.filter((data) => model.allowedData?.includes(data))
				.map((data) => dataLabel(data))
				.join(", ");
		},
		[t, dataLabel],
	);
}

function usePostureLabel() {
	const { t } = useTranslation("admin");
	return useCallback(
		(posture: string) => {
			switch (posture.toUpperCase()) {
				case "HOSTED":
					return t("govModelsPostureHosted", "Hosted GPAI");
				case "OPEN_LICENCE":
					return t("govModelsPostureOpen", "Open-licence GPAI");
				case "CLOSED":
					return t("govModelsPostureClosed", "Closed GPAI");
				case "SYSTEMIC":
					return t("govModelsPostureSystemic", "GPAI with systemic risk");
				default:
					return t("govModelsPostureUnknown", "GPAI posture unknown");
			}
		},
		[t],
	);
}

interface Draft {
	approval: ModelApproval;
	allowedData: DataClass[];
	note: string;
}

function initialDraft(model: GovModel): Draft {
	return {
		approval: model.approval,
		allowedData:
			model.allowedData ??
			(model.approval === "approved" ? [...DATA_CLASSES] : []),
		note: model.note ?? "",
	};
}

function sameData(a: DataClass[], b: DataClass[]) {
	return a.length === b.length && a.every((data) => b.includes(data));
}

function isDirty(draft: Draft, initial: Draft) {
	return (
		draft.approval !== initial.approval ||
		!sameData(draft.allowedData, initial.allowedData) ||
		draft.note.trim() !== initial.note.trim()
	);
}

export interface ModelApprovalEditorProps {
	model: GovModel;
	/** A model nobody has called yet: hides usage and GPAI facts. */
	isNew?: boolean;
	onSaved?: (model: GovModel) => void;
	className?: string;
}

/** Approval, allowed data and note for one model, saved through the governance API. */
export function ModelApprovalEditor(props: ModelApprovalEditorProps) {
	return (
		<EditorForm
			key={`${props.model.key}:${props.model.updatedAt ?? ""}`}
			{...props}
		/>
	);
}

function EditorForm({
	model,
	isNew = false,
	onSaved,
	className,
}: ModelApprovalEditorProps) {
	const { t } = useTranslation("admin");
	const hosting = useHostingLabel();
	const noteId = useId();
	const save = useGovSaveModel();
	const initial = useMemo(() => initialDraft(model), [model]);
	const [draft, setDraft] = useState<Draft>(initial);

	const dirty = isDirty(draft, initial);
	const canSave = dirty && draft.approval !== "needs_review" && !save.isPending;

	const setApproval = useCallback(
		(approval: SettableApproval) =>
			setDraft((current) => ({ ...current, approval })),
		[],
	);

	const toggleData = useCallback((data: DataClass, on: boolean) => {
		setDraft((current) => ({
			...current,
			allowedData: on
				? DATA_CLASSES.filter(
						(d) => d === data || current.allowedData.includes(d),
					)
				: current.allowedData.filter((d) => d !== data),
		}));
	}, []);

	const handleSave = useCallback(() => {
		if (draft.approval === "needs_review") return;
		const note = draft.note.trim();
		save.mutate(
			{
				provider: model.provider,
				modelId: model.modelId,
				approval: draft.approval,
				allowedData: draft.approval === "blocked" ? [] : draft.allowedData,
				note: note.length > 0 ? note : null,
			},
			{
				onSuccess: (saved) => {
					toast.success(
						t("govModelsSaved", "Saved the approval for {{model}}", {
							model: model.modelId,
						}),
					);
					onSaved?.(saved);
				},
			},
		);
	}, [draft, model.provider, model.modelId, save, onSaved, t]);

	return (
		<div className={cn("flex flex-col gap-5", className)}>
			<div>
				<div className="flex flex-wrap items-center gap-2">
					<h2 className="min-w-0 break-words text-lg font-semibold">
						{model.modelId}
					</h2>
					{isNew ? null : <ApprovalChip approval={model.approval} />}
				</div>
				<p className="mt-1 text-xs text-muted-foreground">
					{model.provider}
					{isNew ? null : ` · ${hosting(model.hosted)}`}
				</p>
			</div>

			<ApprovalPicker
				value={draft.approval}
				isNew={isNew}
				onChange={setApproval}
			/>

			<MaySeeField
				value={draft.allowedData}
				disabled={draft.approval === "blocked"}
				onToggle={toggleData}
			/>

			<div className="flex flex-col gap-1.5">
				<Label htmlFor={noteId} className="text-sm font-semibold">
					{t("govModelsNote", "Note")}
				</Label>
				<Textarea
					id={noteId}
					rows={3}
					value={draft.note}
					onChange={(event) =>
						setDraft((current) => ({ ...current, note: event.target.value }))
					}
					placeholder={t(
						"govModelsNotePlaceholder",
						"Why this choice, for the next reviewer",
					)}
				/>
			</div>

			{isNew ? null : <UsedInList model={model} />}
			{isNew ? null : <GpaiFacts model={model} />}

			{save.error ? (
				<p
					role="alert"
					className="rounded-lg border border-critical-line bg-critical-bg px-3 py-2 text-sm text-critical"
				>
					{save.error.message ||
						t("govModelsSaveFailed", "The approval could not be saved.")}
				</p>
			) : null}

			<div className="flex flex-wrap items-center gap-3">
				<Button type="button" onClick={handleSave} disabled={!canSave}>
					{save.isPending
						? t("govModelsSaving", "Saving…")
						: t("govModelsSave", "Save")}
				</Button>
				{dirty && draft.approval === "needs_review" ? (
					<span className="text-xs text-muted-foreground">
						{t("govModelsPickApproval", "Pick an approval to save.")}
					</span>
				) : null}
			</div>
		</div>
	);
}

function ApprovalPicker({
	value,
	isNew,
	onChange,
}: {
	value: ModelApproval;
	isNew: boolean;
	onChange: (approval: SettableApproval) => void;
}) {
	const { t } = useTranslation("admin");
	const labelId = useId();
	const refs = useRef<(HTMLButtonElement | null)[]>([]);
	const labels: Record<SettableApproval, string> = {
		approved: t("govApprovalApproved", "Approved"),
		restricted: t("govApprovalRestricted", "Restricted"),
		blocked: t("govApprovalBlocked", "Blocked"),
	};
	const help: Record<ModelApproval, string> = {
		approved: t(
			"govModelsHelpApproved",
			"Any project may use it for the data ticked below.",
		),
		restricted: t(
			"govModelsHelpRestricted",
			"Only for the data ticked below. Sending anything else shows up as an issue on the project.",
		),
		blocked: t(
			"govModelsHelpBlocked",
			"No project may use it. Projects that use it get a blocking issue and can’t be published.",
		),
		needs_review: isNew
			? t("govModelsHelpNew", "Pick how projects may use it.")
			: t(
					"govModelsHelpNeedsReview",
					"Projects already call it. Pick an approval to clear their issue.",
				),
	};
	const selectedIndex = APPROVAL_CHOICES.indexOf(value as SettableApproval);

	const handleKey = (
		event: KeyboardEvent<HTMLButtonElement>,
		index: number,
	) => {
		const step =
			event.key === "ArrowRight" || event.key === "ArrowDown"
				? 1
				: event.key === "ArrowLeft" || event.key === "ArrowUp"
					? -1
					: 0;
		if (step === 0) return;
		event.preventDefault();
		const next =
			(index + step + APPROVAL_CHOICES.length) % APPROVAL_CHOICES.length;
		onChange(APPROVAL_CHOICES[next]);
		refs.current[next]?.focus();
	};

	return (
		<div>
			<div id={labelId} className="mb-2 text-sm font-semibold">
				{t("govModelsApproval", "Approval")}
			</div>
			<div
				role="radiogroup"
				aria-labelledby={labelId}
				className="flex overflow-hidden rounded-lg border"
			>
				{APPROVAL_CHOICES.map((choice, index) => {
					const on = value === choice;
					return (
						<button
							key={choice}
							ref={(node) => {
								refs.current[index] = node;
							}}
							type="button"
							// biome-ignore lint/a11y/useSemanticElements: a roving radiogroup of buttons, styled as cards
							role="radio"
							aria-checked={on}
							tabIndex={on || (selectedIndex < 0 && index === 0) ? 0 : -1}
							onClick={() => onChange(choice)}
							onKeyDown={(event) => handleKey(event, index)}
							className={cn(
								"h-9 flex-1 border-r text-sm font-medium text-muted-foreground transition-colors last:border-r-0 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
								on && "bg-foreground text-background hover:text-background",
							)}
						>
							{labels[choice]}
						</button>
					);
				})}
			</div>
			<p className="mt-2 text-xs leading-relaxed text-muted-foreground">
				{help[value]}
			</p>
		</div>
	);
}

function MaySeeField({
	value,
	disabled,
	onToggle,
}: {
	value: DataClass[];
	disabled: boolean;
	onToggle: (data: DataClass, on: boolean) => void;
}) {
	const { t } = useTranslation("admin");
	const dataLabel = useDataClassLabel();
	const baseId = useId();
	return (
		<fieldset
			disabled={disabled}
			className="m-0 border-0 p-0 disabled:opacity-60"
		>
			<legend className="mb-1.5 text-sm font-semibold">
				{t("govModelsMaySee", "May see")}
			</legend>
			{DATA_CLASSES.map((data) => {
				const id = `${baseId}-${data}`;
				return (
					<div key={data} className="flex items-center gap-2 py-1">
						<Checkbox
							id={id}
							checked={value.includes(data)}
							disabled={disabled}
							onCheckedChange={(checked) => onToggle(data, checked === true)}
						/>
						<Label htmlFor={id} className="text-sm font-normal">
							{dataLabel(data, true)}
						</Label>
					</div>
				);
			})}
		</fieldset>
	);
}

function UsedInList({ model }: { model: GovModel }) {
	const { t } = useTranslation("admin");
	return (
		<div>
			<div className="mb-1 text-sm font-semibold">
				{t("govModelsUsedIn", "Used in")}
			</div>
			{model.projects.length === 0 ? (
				<p className="text-sm text-muted-foreground">
					{t("govModelsUsedInNone", "No project uses it yet.")}
				</p>
			) : (
				<ul className="m-0 list-none p-0">
					{model.projects.map((project) => (
						<li
							key={project.appId}
							className="flex items-center gap-2 border-t py-2 text-sm first:border-t-0"
						>
							<Link
								href={govHref.project(project.appId, "uses")}
								className="min-w-0 flex-1 truncate text-primary hover:underline"
							>
								{project.name}
							</Link>
							<span className="tabular-nums text-muted-foreground">
								{formatCost(project.spend30dMicros)}
							</span>
						</li>
					))}
				</ul>
			)}
		</div>
	);
}

function GpaiFacts({ model }: { model: GovModel }) {
	const { t } = useTranslation("admin");
	const posture = usePostureLabel();
	const hosting = useHostingLabel();
	const facts = [
		posture(model.posture),
		hosting(model.hosted),
		model.openLicence
			? t("govModelsOpenLicence", "open licence")
			: t("govModelsClosedLicence", "closed licence"),
		model.systemicRisk
			? t("govModelsSystemicRisk", "systemic risk")
			: t("govModelsNoSystemicRisk", "no systemic risk"),
	];
	return (
		<p className="border-t pt-3 text-xs leading-relaxed text-muted-foreground">
			<span className="font-medium">
				{t("govModelsGpaiFacts", "GPAI facts")}:
			</span>{" "}
			{facts.join(" · ")}
		</p>
	);
}
