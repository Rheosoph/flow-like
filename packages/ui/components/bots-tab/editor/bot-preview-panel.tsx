"use client";

import { useTranslation } from "@flow-like/locales";
import { Cloud, Laptop, type LucideIcon, Server } from "lucide-react";
import { useBotLabels } from "../../../hooks/use-bots";
import { cn } from "../../../lib/utils";
import {
	type BotCapability,
	type BotLocation,
	type BotSystemKey,
	FLOWPILOT_CAPABILITY,
} from "../../../state/backend-state/bot-state";
import { BotAvatar } from "../../bots";
import { DataSensitivityBadges } from "../../ui/data-classification";
import { BOT_CAPABILITY_ICONS } from "./bot-capability-groups";
import { type BotDraft, hasFixedLocation, hasFlowPilot } from "./bot-draft";
import { useBotCapabilityCopy, useBotLocationCopy } from "./bot-editor-copy";
import { BotTag } from "./bot-editor-parts";

export const BOT_LOCATION_ICONS: Readonly<Record<BotLocation, LucideIcon>> = {
	server: Cloud,
	desktop: Laptop,
	device: Server,
};

const SUMMARY_LIMIT = 6;
const COMPACT_SUMMARY_LIMIT = 3;

export interface BotIdentityChange {
	name?: string;
	description?: string;
}

/** The bot as it will look, with its name and description editable in place. */
export function BotPreviewPanel({
	draft,
	system,
	readOnly = false,
	compact = false,
	badge,
	nameInvalid = false,
	onChange,
	className,
}: Readonly<{
	draft: BotDraft;
	system: BotSystemKey | null;
	readOnly?: boolean;
	/** A small avatar beside the name, for a narrow editor where the preview sits above the step. */
	compact?: boolean;
	badge?: string;
	nameInvalid?: boolean;
	onChange?: (change: BotIdentityChange) => void;
	className?: string;
}>) {
	const { t } = useTranslation("bots");
	const defaults = useBotLabels()({ system });
	const label =
		draft.name.trim() || defaults.name || t("editor.preview.unnamed");
	const identity = readOnly ? (
		<ReadOnlyIdentity
			name={label}
			description={draft.description.trim() || defaults.description}
			compact={compact}
		/>
	) : (
		<EditableIdentity
			draft={draft}
			defaults={defaults}
			nameInvalid={nameInvalid}
			compact={compact}
			onChange={onChange}
		/>
	);
	return (
		<aside
			aria-label={t("editor.preview.label")}
			className={cn(
				"min-w-0 overflow-hidden rounded-2xl border border-border bg-card",
				className,
			)}
		>
			{compact ? (
				<div className="flex items-center gap-3 p-3">
					<span className="shrink-0 rounded-xl bg-radial from-primary/15 to-transparent to-70% p-1">
						<BotAvatar appearance={draft.appearance} size={64} label={label} />
					</span>
					<div className="flex min-w-0 flex-1 flex-col gap-0.5">{identity}</div>
				</div>
			) : (
				<>
					<div className="flex items-center justify-between gap-2 px-5 pt-5">
						<span className="text-[0.625rem] font-bold tracking-[0.14em] text-muted-foreground uppercase">
							{t("editor.preview.eyebrow")}
						</span>
						{badge && <BotTag className="text-[0.625rem]">{badge}</BotTag>}
					</div>
					<div className="flex min-h-52 items-center justify-center bg-radial from-primary/10 to-transparent to-70% px-6 py-6">
						<BotAvatar appearance={draft.appearance} size={168} label={label} />
					</div>
					<div className="flex flex-col gap-1 px-4 pb-4 text-center">
						{identity}
					</div>
				</>
			)}
			<BotPreviewSummary
				draft={draft}
				abilities={
					hasFlowPilot({ system, capabilities: draft.capabilities })
						? [FLOWPILOT_CAPABILITY]
						: draft.capabilities
				}
				showLocation={!hasFixedLocation(system)}
				badge={compact ? badge : undefined}
				compact={compact}
			/>
		</aside>
	);
}

function ReadOnlyIdentity({
	name,
	description,
	compact,
}: Readonly<{ name: string; description: string; compact: boolean }>) {
	return (
		<>
			<h3
				className={cn(
					"font-semibold tracking-tight wrap-break-word",
					compact ? "truncate text-base" : "text-2xl",
				)}
			>
				{name}
			</h3>
			<p
				className={cn(
					"text-xs leading-relaxed text-muted-foreground",
					compact ? "line-clamp-2" : "min-h-10",
				)}
			>
				{description}
			</p>
		</>
	);
}

function EditableIdentity({
	draft,
	defaults,
	nameInvalid,
	compact,
	onChange,
}: Readonly<{
	draft: BotDraft;
	defaults: { name: string; description: string };
	nameInvalid: boolean;
	compact: boolean;
	onChange?: (change: BotIdentityChange) => void;
}>) {
	const { t } = useTranslation("bots");
	return (
		<>
			<input
				aria-label={t("editor.preview.name")}
				aria-invalid={nameInvalid || undefined}
				value={draft.name}
				placeholder={defaults.name || t("editor.preview.namePlaceholder")}
				onChange={(event) => onChange?.({ name: event.target.value })}
				className={cn(
					"w-full rounded-lg border border-transparent bg-transparent px-2 py-1 font-semibold tracking-tight outline-none placeholder:text-muted-foreground/70 hover:border-border focus-visible:border-ring aria-invalid:border-destructive",
					compact ? "text-lg" : "text-center text-2xl",
				)}
			/>
			<textarea
				aria-label={t("editor.preview.description")}
				value={draft.description}
				rows={compact ? 1 : 2}
				placeholder={
					defaults.description || t("editor.preview.descriptionPlaceholder")
				}
				onChange={(event) => onChange?.({ description: event.target.value })}
				className={cn(
					"field-sizing-content w-full resize-none rounded-lg border border-transparent bg-transparent px-2 py-1 text-xs leading-relaxed text-muted-foreground outline-none placeholder:text-muted-foreground/70 hover:border-border focus-visible:border-ring",
					compact ? "max-h-24" : "min-h-10 text-center",
				)}
			/>
			{defaults.name && (
				<p
					className={cn(
						"text-[0.6875rem] text-muted-foreground",
						compact && "px-2",
					)}
				>
					{t("editor.preview.defaultHint", { name: defaults.name })}
				</p>
			)}
		</>
	);
}

/** Where it runs, what it may handle and what it can do. Compact keeps it to one wrapping row. */
function BotPreviewSummary({
	draft,
	abilities,
	showLocation,
	badge,
	compact,
}: Readonly<{
	draft: BotDraft;
	abilities: readonly BotCapability[];
	showLocation: boolean;
	badge?: string;
	compact: boolean;
}>) {
	const { t } = useTranslation("bots");
	const capabilityCopy = useBotCapabilityCopy();
	const locationCopy = useBotLocationCopy();
	const LocationIcon = BOT_LOCATION_ICONS[draft.location];
	const shown = abilities.slice(
		0,
		compact ? COMPACT_SUMMARY_LIMIT : SUMMARY_LIMIT,
	);
	const hidden = abilities.length - shown.length;
	const where = (
		<>
			{badge && <BotTag className="bg-primary/15 text-primary">{badge}</BotTag>}
			{showLocation && (
				<BotTag>
					<LocationIcon className="size-3" aria-hidden />
					{locationCopy(draft.location).label}
				</BotTag>
			)}
			<DataSensitivityBadges value={draft.classification} />
		</>
	);
	const what = (
		<>
			{shown.map((capability) => {
				const Icon = BOT_CAPABILITY_ICONS[capability];
				return (
					<BotTag key={capability}>
						<Icon className="size-3" aria-hidden />
						{capabilityCopy(capability).label}
					</BotTag>
				);
			})}
			{hidden > 0 && <BotTag>+{hidden}</BotTag>}
			{abilities.length === 0 && (
				<span className="text-[0.6875rem] text-muted-foreground">
					{t("editor.preview.noCapabilities")}
				</span>
			)}
		</>
	);
	if (compact)
		return (
			<div className="flex flex-wrap items-center gap-1.5 border-t border-border px-3 py-2.5">
				{where}
				{what}
			</div>
		);
	return (
		<div className="flex flex-col gap-3 border-t border-border px-4 py-4">
			<div className="flex flex-wrap items-center justify-center gap-1.5">
				{where}
			</div>
			<div className="flex flex-wrap justify-center gap-1.5">{what}</div>
		</div>
	);
}
