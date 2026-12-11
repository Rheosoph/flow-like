import {
	AlertTriangle,
	Check,
	Info,
	Loader2,
	Wand2,
	XCircle,
} from "lucide-react";
import { useState } from "react";
import { cn } from "../../../../lib/utils";
import type {
	ForecastAggregation,
	ForecastIntervalUnit,
	ForecastResample,
	StudioForecastFinding,
	StudioForecastInspection,
	StudioForecastMappingPatch,
} from "../../../../state/backend-state/query-state";
import { Button } from "../../../ui/button";
import { Input } from "../../../ui/input";
import { Label } from "../../../ui/label";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../../../ui/select";
import {
	AGGREGATION_LABELS,
	EMPTY_INTERVAL_LABELS,
	FIXED_UNITS,
	type FixedIntervalUnit,
	INTERVAL_UNITS,
	changeResample,
	intervalToMs,
	msToInterval,
	readySummary,
	unitLabel,
} from "./forecast-resample";
import type { ForecastInspectionState } from "./use-forecast-inspection";

const SEVERITY_ICON = {
	error: XCircle,
	warning: AlertTriangle,
	info: Info,
} as const;

const SEVERITY_TONE = {
	error: "text-destructive",
	warning: "text-amber-600 dark:text-amber-400",
	info: "text-muted-foreground",
} as const;

export function ForecastFindings({
	inspection,
	onFix,
}: Readonly<{
	inspection: StudioForecastInspection;
	onFix: (patch: StudioForecastMappingPatch) => void;
}>) {
	return (
		<ul className="space-y-2.5" aria-label="Data check findings">
			{inspection.findings.map((finding, index) => (
				<FindingRow
					key={`${finding.code}-${index}`}
					finding={finding}
					onFix={onFix}
				/>
			))}
		</ul>
	);
}

function FindingRow({
	finding,
	onFix,
}: Readonly<{
	finding: StudioForecastFinding;
	onFix: (patch: StudioForecastMappingPatch) => void;
}>) {
	const Icon = SEVERITY_ICON[finding.severity];
	const fixes = finding.fixes ?? [];
	return (
		<li className="space-y-1.5">
			<div className="flex items-start gap-2">
				<Icon
					className={cn(
						"mt-0.5 size-3.5 shrink-0",
						SEVERITY_TONE[finding.severity],
					)}
					aria-hidden
				/>
				<p
					className={cn(
						"text-xs leading-relaxed",
						finding.severity === "info" && "text-muted-foreground",
					)}
				>
					{finding.message}
				</p>
			</div>
			{fixes.length > 0 && (
				<div className="flex flex-wrap gap-1.5 pl-5">
					{fixes.map((fix, index) => (
						<Button
							key={fix.label}
							type="button"
							size="sm"
							variant={index === 0 ? "default" : "outline"}
							className="h-auto min-h-7 whitespace-normal py-1 text-left text-xs"
							onClick={() => onFix(fix.mapping)}
						>
							{index === 0 && <Wand2 className="size-3" />}
							{fix.label}
						</Button>
					))}
				</div>
			)}
		</li>
	);
}

export function ForecastDataCheck({
	check,
	resample,
	onFix,
	onResampleChange,
}: Readonly<{
	check: ForecastInspectionState;
	resample: ForecastResample | null;
	onFix: (patch: StudioForecastMappingPatch) => void;
	onResampleChange: (resample: ForecastResample | null) => void;
}>) {
	if (check.status === "idle" && !resample) return null;
	if (check.status === "unavailable" && !resample) return null;
	return (
		<section
			className="space-y-3 rounded-lg border border-primary/20 bg-primary/5 p-3"
			aria-label="Data check"
		>
			<div className="flex items-center justify-between gap-2">
				<p className="text-xs font-medium">Data check</p>
				{check.status === "checking" && (
					<span
						className="flex items-center gap-1 text-[11px] text-muted-foreground"
						aria-live="polite"
					>
						<Loader2 className="size-3 animate-spin" />
						Checking…
					</span>
				)}
			</div>
			{check.status === "done" && (
				<CheckResult inspection={check.inspection} onFix={onFix} />
			)}
			{resample && (
				<ResampleControls resample={resample} onChange={onResampleChange} />
			)}
		</section>
	);
}

function CheckResult({
	inspection,
	onFix,
}: Readonly<{
	inspection: StudioForecastInspection;
	onFix: (patch: StudioForecastMappingPatch) => void;
}>) {
	return (
		<div className="space-y-2.5">
			{inspection.ready && (
				<p className="flex items-start gap-2 text-xs">
					<Check
						className="mt-0.5 size-3.5 shrink-0 text-primary"
						aria-hidden
					/>
					<span>{readySummary(inspection)} Ready to forecast.</span>
				</p>
			)}
			{inspection.findings.length > 0 && (
				<ForecastFindings inspection={inspection} onFix={onFix} />
			)}
		</div>
	);
}

function ResampleControls({
	resample,
	onChange,
}: Readonly<{
	resample: ForecastResample;
	onChange: (resample: ForecastResample | null) => void;
}>) {
	const update = (change: Partial<ForecastResample>) =>
		onChange(changeResample(resample, change));
	return (
		<div
			className="space-y-2 border-t border-primary/10 pt-3"
			aria-label="Combine rows"
		>
			<p className="text-xs font-medium">Combine rows</p>
			<div className="grid grid-cols-2 gap-2">
				<div className="space-y-1">
					<Label htmlFor="forecast-resample-every" className="text-[11px]">
						Every
					</Label>
					<NumberField
						id="forecast-resample-every"
						value={resample.every}
						onValid={(every) => {
							if (every !== null) update({ every });
						}}
					/>
				</div>
				<LabeledSelect
					label="Interval unit"
					value={resample.unit}
					onChange={(unit) => update({ unit: unit as ForecastIntervalUnit })}
					options={INTERVAL_UNITS.map((unit) => ({
						value: unit,
						label: unitLabel(unit, resample.every),
					}))}
				/>
				<LabeledSelect
					label="Combine with"
					value={resample.aggregation}
					onChange={(aggregation) =>
						update({ aggregation: aggregation as ForecastAggregation })
					}
					options={Object.entries(AGGREGATION_LABELS).map(([value, label]) => ({
						value,
						label,
					}))}
				/>
				<LabeledSelect
					label="Empty intervals"
					value={resample.empty_intervals ?? "missing"}
					disabled={resample.aggregation === "count"}
					onChange={(empty) =>
						update({ empty_intervals: empty as "missing" | "zero" })
					}
					options={Object.entries(EMPTY_INTERVAL_LABELS).map(
						([value, label]) => ({
							value,
							label,
						}),
					)}
				/>
			</div>
			<Button
				type="button"
				variant="ghost"
				size="sm"
				className="h-7 px-2 text-xs"
				onClick={() => onChange(null)}
			>
				Remove
			</Button>
		</div>
	);
}

export function ForecastIntervalOverride({
	value,
	onChange,
}: Readonly<{ value: string; onChange: (milliseconds: string) => void }>) {
	const [chosen, setChosen] = useState<FixedIntervalUnit>("second");
	const ms = Number(value);
	const parsed = Number.isSafeInteger(ms) && ms > 0 ? msToInterval(ms) : null;
	const unit =
		parsed && ms % intervalToMs(1, chosen) !== 0 ? parsed.unit : chosen;
	const every = parsed ? ms / intervalToMs(1, unit) : null;
	return (
		<div className="mt-2 grid grid-cols-2 gap-2">
			<div className="space-y-1">
				<Label htmlFor="forecast-frequency" className="text-xs">
					Every
				</Label>
				<NumberField
					id="forecast-frequency"
					value={every}
					allowEmpty
					placeholder="Infer from timestamps"
					onValid={(next) =>
						onChange(next === null ? "" : String(intervalToMs(next, unit)))
					}
				/>
			</div>
			<LabeledSelect
				label="Override unit"
				value={unit}
				onChange={(next) => {
					const nextUnit = next as FixedIntervalUnit;
					setChosen(nextUnit);
					if (every) onChange(String(intervalToMs(every, nextUnit)));
				}}
				options={FIXED_UNITS.map((item) => ({
					value: item,
					label: unitLabel(item, every ?? 2),
				}))}
			/>
			<p className="col-span-2 text-[10px] text-muted-foreground">
				Leave empty to infer the step from the timestamps. Use the data check
				above to combine irregular rows.
			</p>
		</div>
	);
}

function NumberField({
	id,
	value,
	onValid,
	allowEmpty = false,
	placeholder,
}: Readonly<{
	id: string;
	value: number | null;
	onValid: (value: number | null) => void;
	allowEmpty?: boolean;
	placeholder?: string;
}>) {
	const [draft, setDraft] = useState<string | null>(null);
	return (
		<Input
			id={id}
			type="number"
			min={1}
			step={1}
			className="h-8 text-xs"
			placeholder={placeholder}
			value={draft ?? (value === null ? "" : String(value))}
			onBlur={() => setDraft(null)}
			onChange={(event) => {
				const text = event.target.value;
				if (text === "" && allowEmpty) {
					setDraft(null);
					onValid(null);
				} else if (/^\d+$/.test(text) && Number(text) >= 1) {
					setDraft(null);
					onValid(Number(text));
				} else setDraft(text);
			}}
		/>
	);
}

function LabeledSelect({
	label,
	value,
	onChange,
	options,
	disabled,
}: Readonly<{
	label: string;
	value: string;
	onChange: (value: string) => void;
	options: { value: string; label: string }[];
	disabled?: boolean;
}>) {
	return (
		<div className="space-y-1">
			<Label className="text-[11px]">{label}</Label>
			<Select value={value} onValueChange={onChange} disabled={disabled}>
				<SelectTrigger className="h-8 text-xs" aria-label={label}>
					<SelectValue />
				</SelectTrigger>
				<SelectContent>
					{options.map((option) => (
						<SelectItem key={option.value} value={option.value}>
							{option.label}
						</SelectItem>
					))}
				</SelectContent>
			</Select>
		</div>
	);
}
