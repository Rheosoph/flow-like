"use client";

import { useTranslation } from "@flow-like/locales";
import { Check, Search, Sparkles } from "lucide-react";
import type { PriceTier } from "../../lib/bit/model-pricing";
import { type IBit, IBitTypes } from "../../lib/schema/bit/bit";
import { cn } from "../../lib/utils";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { ProviderGlyph } from "../ui/model-kit";
import { PriceTierMark, usePriceText } from "../ui/model-price";
import {
	type CatalogEntry,
	type CatalogFilter,
	type CatalogKind,
	LONG_CONTEXT_TOKENS,
	contextTokens,
} from "./catalog-picker-model";

export type CatalogTab = CatalogKind | "all";

export function useCatalogLabels() {
	const { t } = useTranslation("chat");
	return {
		kind: {
			all: t("models.kind.all", "All"),
			chat: t("models.kind.chat", "Chat"),
			media: t("models.kind.media", "Images & video"),
			voice: t("models.kind.voice", "Voice & music"),
			listening: t("models.kind.listening", "Listening"),
			search: t("models.kind.search", "Search & memory"),
			forecasts: t("models.kind.forecasts", "Forecasts"),
			other: t("models.kind.other", "Other"),
		} satisfies Record<CatalogTab, string>,
		filter: {
			mine: t("models.filter.mine", "In my models"),
			device: t("models.filter.device", "On this device"),
			hosted: t("models.filter.hosted", "Hosted"),
			free: t("models.filter.free", "Free"),
			images: t("models.filter.images", "Reads images"),
			long: t("models.filter.long", "Long documents"),
		} satisfies Record<CatalogFilter, string>,
		run: {
			hosted: t("models.run.hosted", "Hosted"),
			local: t("models.run.local", "On this device"),
			ownKey: t("models.run.ownKey", "Your API key"),
		},
	};
}

export type CatalogLabels = ReturnType<typeof useCatalogLabels>;

export function CatalogSearch({
	value,
	count,
	onChange,
}: Readonly<{ value: string; count: number; onChange: (v: string) => void }>) {
	const { t } = useTranslation("chat");
	return (
		<div className="relative">
			<Search
				aria-hidden
				className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground"
			/>
			<Input
				aria-label={t("models.catalog.searchLabel", "Search models")}
				placeholder={t(
					"models.catalog.search",
					"Search {{count}} models by name, maker or task",
					{ count },
				)}
				value={value}
				onChange={(event) => onChange(event.target.value)}
				className="h-10 rounded-xl pl-9 text-[15px]"
			/>
		</div>
	);
}

export function CatalogKindTabs({
	tabs,
	value,
	labels,
	onChange,
}: Readonly<{
	tabs: readonly { id: CatalogTab; count: number }[];
	value: CatalogTab;
	labels: CatalogLabels;
	onChange: (tab: CatalogTab) => void;
}>) {
	const { t } = useTranslation("chat");
	return (
		<div
			role="tablist"
			aria-label={t("models.catalog.kinds", "What the model is for")}
			className="-mx-1 flex gap-1.5 overflow-x-auto px-1 pb-0.5 [scrollbar-width:none]"
		>
			{tabs.map((tab) => {
				const selected = tab.id === value;
				return (
					<Button
						key={tab.id}
						type="button"
						role="tab"
						aria-selected={selected}
						variant={selected ? "default" : "outline"}
						size="sm"
						onClick={() => onChange(tab.id)}
						className="h-8 shrink-0 rounded-full px-3 text-[13px]"
					>
						{labels.kind[tab.id]}
						<span className="font-normal opacity-70 tabular-nums">
							{tab.count}
						</span>
					</Button>
				);
			})}
		</div>
	);
}

export function CatalogFilterChips({
	filters,
	active,
	labels,
	onToggle,
}: Readonly<{
	filters: readonly CatalogFilter[];
	active: ReadonlySet<CatalogFilter>;
	labels: CatalogLabels;
	onToggle: (filter: CatalogFilter) => void;
}>) {
	const { t } = useTranslation("chat");
	return (
		<fieldset
			aria-label={t("models.filter.label", "Filters")}
			className="m-0 -mx-1 flex gap-1.5 overflow-x-auto border-0 p-0 px-1 pb-0.5 [scrollbar-width:none]"
		>
			{filters.map((filter) => {
				const on = active.has(filter);
				return (
					<Button
						key={filter}
						type="button"
						variant="outline"
						size="sm"
						aria-pressed={on}
						onClick={() => onToggle(filter)}
						className={cn(
							"h-8 shrink-0 gap-1.5 rounded-lg px-2.5 text-xs font-normal",
							on &&
								"border-primary/50 bg-primary/10 text-foreground hover:bg-primary/15",
						)}
					>
						{on && <Check aria-hidden className="size-3" />}
						{labels.filter[filter]}
					</Button>
				);
			})}
		</fieldset>
	);
}

export function AutoBanner({
	onKeepAuto,
}: Readonly<{ onKeepAuto: () => void }>) {
	const { t } = useTranslation("chat");
	return (
		<div className="flex items-center gap-2.5 rounded-xl border border-primary/30 bg-primary/5 py-2 pr-2 pl-3">
			<Sparkles aria-hidden className="size-4 shrink-0 text-primary" />
			<span className="min-w-0 flex-1 text-[13px] leading-snug">
				{t(
					"models.catalog.autoHint",
					"Not sure? Auto uses your profile's default model.",
				)}
			</span>
			<Button type="button" size="sm" variant="secondary" onClick={onKeepAuto}>
				{t("models.catalog.keepAuto", "Keep Auto")}
			</Button>
		</div>
	);
}

export interface CatalogPick {
	id: string;
	label: string;
	entry: CatalogEntry;
}

export function CatalogPicks({
	picks,
	labels,
	onOpen,
}: Readonly<{
	picks: readonly CatalogPick[];
	labels: CatalogLabels;
	onOpen: (bit: IBit) => void;
}>) {
	const { t } = useTranslation("chat");
	return (
		<section aria-labelledby="catalog-picks" className="flex flex-col gap-2.5">
			<h3
				id="catalog-picks"
				className="m-0 px-1 text-[13px] font-semibold text-muted-foreground"
			>
				{t("models.catalog.picks", "Start with one of these")}
			</h3>
			<div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
				{picks.map((pick) => (
					<button
						key={pick.id}
						type="button"
						onClick={() => onOpen(pick.entry.bit)}
						className="flex min-w-0 flex-col gap-1.5 rounded-xl border bg-muted/30 p-3.5 text-left transition-colors hover:bg-muted/60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
					>
						<span className="text-[11px] font-semibold tracking-wide text-primary uppercase">
							{pick.label}
						</span>
						<span className="truncate text-[15px] font-semibold">
							{pick.entry.name}
						</span>
						<span className="truncate text-xs text-muted-foreground">
							{pick.entry.maker} · {labels.run[pick.entry.run]}
						</span>
						{pick.entry.bit.meta?.en?.description && (
							<span className="line-clamp-2 text-[13px] leading-snug text-muted-foreground">
								{pick.entry.bit.meta.en.description}
							</span>
						)}
					</button>
				))}
			</div>
		</section>
	);
}

export type CatalogRowAction =
	| { kind: "use"; inUse: boolean }
	| { kind: "add"; added: boolean };

export function CatalogRow({
	entry,
	tier,
	action,
	labels,
	busy,
	onOpen,
	onAct,
}: Readonly<{
	entry: CatalogEntry;
	tier?: PriceTier;
	action: CatalogRowAction;
	labels: CatalogLabels;
	busy: boolean;
	onOpen: (bit: IBit) => void;
	onAct: (entry: CatalogEntry) => void;
}>) {
	const { t } = useTranslation("chat");
	const priceText = usePriceText();
	const price = priceText(entry.price);
	const done = action.kind === "use" ? action.inUse : action.added;
	const meta = [
		entry.maker,
		labels.run[entry.run],
		entry.kind === "chat" && entry.bit.type === IBitTypes.Vlm
			? labels.filter.images
			: "",
		entry.kind === "chat" && contextTokens(entry.bit) >= LONG_CONTEXT_TOKENS
			? labels.filter.long
			: "",
	]
		.filter(Boolean)
		.join(" · ");
	const description = entry.bit.meta?.en?.description?.trim();
	return (
		<div
			className={cn(
				"flex items-center gap-3 rounded-xl p-2",
				action.kind === "use" && action.inUse && "bg-primary/8",
			)}
		>
			<button
				type="button"
				onClick={() => onOpen(entry.bit)}
				aria-label={t("models.row.about", "About {{name}}", {
					name: entry.name,
				})}
				className="flex min-w-0 flex-1 items-center gap-3 rounded-lg text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			>
				<ProviderGlyph bit={entry.bit} size={36} />
				<span className="flex min-w-0 flex-1 flex-col gap-0.5">
					<span className="flex min-w-0 items-center gap-1.5">
						<span className="truncate text-sm font-semibold">{entry.name}</span>
						{entry.mine && (
							<Badge
								variant="secondary"
								className="h-4.5 shrink-0 px-1.5 text-[10px]"
							>
								{labels.filter.mine}
							</Badge>
						)}
					</span>
					<span className="truncate text-xs text-muted-foreground">{meta}</span>
					{description && (
						<span className="hidden truncate text-xs text-muted-foreground/90 sm:block">
							{description}
						</span>
					)}
				</span>
			</button>
			<span className="hidden w-28 shrink-0 flex-col items-end text-right sm:flex">
				<span className="truncate text-xs">{price.main}</span>
				{tier && !price.free && (
					<PriceTierMark tier={tier} type={entry.bit.type} />
				)}
			</span>
			<Button
				type="button"
				size="sm"
				variant={done ? "default" : "secondary"}
				disabled={busy || (action.kind === "add" && action.added)}
				aria-label={
					action.kind === "use"
						? action.inUse
							? t("models.row.inUseAria", "{{name}} is in use", {
									name: entry.name,
								})
							: t("models.row.useAria", "Use {{name}} in your chats", {
									name: entry.name,
								})
						: t("models.row.addAria", "Add {{name}} to your models", {
								name: entry.name,
							})
				}
				onClick={() => onAct(entry)}
				className="h-8 min-w-16 shrink-0 text-xs"
			>
				{action.kind === "use"
					? action.inUse
						? t("models.row.inUse", "In use")
						: t("models.row.use", "Use")
					: action.added
						? t("models.row.added", "Added")
						: t("models.row.add", "Add")}
			</Button>
		</div>
	);
}
