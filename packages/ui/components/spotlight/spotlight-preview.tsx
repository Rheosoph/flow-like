"use client";

import { useTranslation } from "@flow-like/locales";
import { Check } from "lucide-react";
import type * as React from "react";
import { formatChord } from "../../lib/spotlight/chords";
import type { SpotlightKind } from "../../lib/spotlight/kinds";
import { cn } from "../../lib/utils";
import { type SpotlightItem, itemKind } from "../../state/spotlight-state";
import { Key, SpotlightGlyph } from "./spotlight-parts";
import { BotFaceIcon } from "./spotlight-sources";
import type { AskBot } from "./use-ask-bots";

export interface PaletteAction {
	id: string;
	label: string;
	icon?: React.ComponentType<{ className?: string }>;
	/** Shown next to it: ↵, →, ⇧↵, ⌥↵. */
	keys?: string;
	tone?: "danger";
	run: () => void;
}

export interface AskPreview {
	question: string;
	bots: readonly AskBot[];
	current: string;
	onPickBot: (key: string) => void;
	/** Shown when there is something to attach. */
	attach?: { label: string; on: boolean; toggle: () => void };
}

export function ActionList({
	actions,
	activeIndex,
	focused,
}: Readonly<{
	actions: readonly PaletteAction[];
	activeIndex: number;
	focused: boolean;
}>) {
	const { t } = useTranslation();
	return (
		<div className="space-y-1">
			<div className="flex items-center justify-between px-1 text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
				<span className={cn(focused && "text-foreground")}>
					{t("palette.preview.actions", "Actions")}
				</span>
				<Key>{formatChord("mod+k")}</Key>
			</div>
			<div role="menu" className="space-y-0.5">
				{actions.map((action, index) => {
					const Icon = action.icon;
					return (
						<button
							key={action.id}
							type="button"
							role="menuitem"
							onMouseDown={(event) => event.preventDefault()}
							onClick={action.run}
							className={cn(
								"flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-accent",
								focused && index === activeIndex && "bg-accent",
								action.tone === "danger" && "text-destructive",
							)}
						>
							{Icon && (
								<Icon className="size-4 shrink-0 text-muted-foreground" />
							)}
							<span className="min-w-0 flex-1 truncate">{action.label}</span>
							{action.keys && <Key>{action.keys}</Key>}
						</button>
					);
				})}
			</div>
		</div>
	);
}

function AskDetails({ ask }: Readonly<{ ask: AskPreview }>) {
	const { t } = useTranslation();
	return (
		<div className="space-y-3">
			<p className="rounded-md border border-border/60 bg-muted/30 px-2.5 py-2 text-sm">
				{ask.question || (
					<span className="text-muted-foreground">
						{t(
							"palette.ask.typeQuestion",
							"Type a question in the field above.",
						)}
					</span>
				)}
			</p>
			{ask.bots.length > 1 && (
				<div className="flex flex-wrap gap-1.5">
					{ask.bots.map((bot) => {
						const on = bot.key === ask.current;
						return (
							<button
								key={bot.key}
								type="button"
								aria-pressed={on}
								onMouseDown={(event) => event.preventDefault()}
								onClick={() => ask.onPickBot(bot.key)}
								className={cn(
									"flex items-center gap-1.5 rounded-full border py-0.5 pl-0.5 pr-2.5 text-xs",
									on
										? "border-primary/60 bg-accent text-foreground"
										: "border-border/60 text-muted-foreground hover:text-foreground",
								)}
							>
								<span className="flex size-5 items-center justify-center overflow-hidden">
									<BotFaceIcon bot={bot} size={20} />
								</span>
								{bot.name}
							</button>
						);
					})}
				</div>
			)}
			{ask.attach && (
				<button
					type="button"
					role="switch"
					aria-checked={ask.attach.on}
					onMouseDown={(event) => event.preventDefault()}
					onClick={ask.attach.toggle}
					className="flex w-full items-center gap-2 rounded-md px-1 py-1 text-left text-xs text-muted-foreground hover:text-foreground"
				>
					<span
						className={cn(
							"flex size-4 items-center justify-center rounded border",
							ask.attach.on
								? "border-primary bg-primary text-primary-foreground"
								: "border-border",
						)}
					>
						{ask.attach.on && <Check className="size-3" />}
					</span>
					{t("palette.ask.sendWith", "Send with {{label}}", {
						label: ask.attach.label,
					})}
				</button>
			)}
		</div>
	);
}

export function SpotlightPreview({
	item,
	kindLabel,
	actions,
	activeAction,
	actionsFocused,
	ask,
	className,
}: Readonly<{
	item: SpotlightItem | undefined;
	kindLabel: (kind: SpotlightKind) => string;
	actions: readonly PaletteAction[];
	activeAction: number;
	actionsFocused: boolean;
	ask?: AskPreview;
	className?: string;
}>) {
	if (!item) return <aside className={className} />;
	const kind = itemKind(item);
	const kindLine = [kindLabel(kind), item.context].filter(Boolean).join(" · ");
	return (
		<aside
			aria-live="polite"
			className={cn("flex flex-col gap-4 overflow-y-auto p-4", className)}
		>
			<div className="flex items-start gap-3">
				<SpotlightGlyph item={item} size="lg" />
				<div className="min-w-0">
					<h3
						className={cn(
							"break-words text-sm font-semibold",
							item.tone === "danger" && "text-destructive",
						)}
					>
						{item.label}
					</h3>
					<p className="truncate text-xs text-muted-foreground">{kindLine}</p>
				</div>
			</div>
			{ask ? (
				<AskDetails ask={ask} />
			) : (
				item.description && (
					<p className="line-clamp-6 text-sm text-muted-foreground">
						{item.description}
					</p>
				)
			)}
			{item.meta && item.meta.length > 0 && (
				<dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
					{item.meta.map((entry) => (
						<div key={entry.label} className="contents">
							<dt className="text-muted-foreground">{entry.label}</dt>
							<dd
								className={cn(
									"truncate text-right",
									entry.tone === "danger" && "text-destructive",
								)}
							>
								{entry.value}
							</dd>
						</div>
					))}
				</dl>
			)}
			{actions.length > 0 && (
				<div className="mt-auto">
					<ActionList
						actions={actions}
						activeIndex={activeAction}
						focused={actionsFocused}
					/>
				</div>
			)}
		</aside>
	);
}
