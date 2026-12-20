"use client";

import { useTranslation } from "@flow-like/locales";
import {
	Check,
	ChevronDown,
	Lightbulb,
	Lock,
	type LucideIcon,
	Sparkles,
	Zap,
} from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import { isTauri } from "../../lib/platform";
import { cn } from "../../lib/utils";
import type { IBot } from "../../state/backend-state/bot-state";
import { answersInThisChat } from "../../state/global-chat/global-chat-bots";
import { useModelCatalog } from "../settings/model-catalog/use-model-catalog";
import { Button } from "../ui/button";
import { Popover, PopoverContent, PopoverTrigger } from "../ui/popover";
import { Separator } from "../ui/separator";
import type { ChatModelModeId } from "./chat-model-modes";
import { ModelCatalogDialog } from "./model-catalog-dialog";
import {
	type ChatModelModeOption,
	type ChatModelModes,
	useChatModelModes,
} from "./use-chat-model-modes";

export const MODE_ICONS: Record<ChatModelModeId, LucideIcon> = {
	auto: Sparkles,
	fast: Zap,
	thorough: Lightbulb,
	device: Lock,
};

/** One line on what each mode is for, under its name. */
export function useModelModeHints(): Record<ChatModelModeId, string> {
	const { t } = useTranslation("chat");
	return useMemo(
		() => ({
			auto: t("models.hint.auto", "Your profile's default model"),
			fast: t("models.hint.fast", "Quick answers and drafts"),
			thorough: t(
				"models.hint.thorough",
				"Thinks it through before it answers",
			),
			device: t("models.hint.device", "Nothing leaves this device"),
		}),
		[t],
	);
}

/** How many models the catalog lists; null until it has loaded. */
export function useCatalogModelCount(): number | null {
	const { catalogBits, foundBits } = useModelCatalog({ webMode: !isTauri() });
	return foundBits.data ? catalogBits.length : null;
}

type ChipBot = Pick<IBot, "model" | "local" | "system" | "location">;

/**
 * Whether the chat's model choice reaches this bot's turns: not for a bot that pins its own model,
 * nor for one whose own host answers (it uses that host's models).
 */
export function chatBotTakesModelChoice(bot?: ChipBot | null): boolean {
	if (!bot) return true;
	return !bot.model?.primary && answersInThisChat(bot, isTauri());
}

export interface ModelModeChipProps {
	/** The bot the composer writes to; the chip hides for one that takes no chat model. */
	bot?: ChipBot | null;
	/** Names the bot in the menu's question. */
	botName?: string;
	className?: string;
	align?: "start" | "center" | "end";
	side?: "top" | "bottom";
	/** Names the model a mode uses rather than the mode, where an "Auto" label would be ambiguous. */
	namesModel?: boolean;
}

/** The composer's model chip: Auto, Fast, Thorough, On this device, and the whole catalog. */
export function ModelModeChip({ bot, ...props }: Readonly<ModelModeChipProps>) {
	if (!chatBotTakesModelChoice(bot)) return null;
	return <ModelModeMenu {...props} />;
}

function ModelModeMenu({
	botName,
	className,
	align = "end",
	side = "bottom",
	namesModel = false,
}: Readonly<Omit<ModelModeChipProps, "bot">>) {
	const { t } = useTranslation("chat");
	const modes = useChatModelModes();
	const answering = namesModel ? modeAnswering(modes) : undefined;
	const ModeIcon = answering ? MODE_ICONS[answering.id] : null;
	const [menuOpen, setMenuOpen] = useState(false);
	const [catalogOpen, setCatalogOpen] = useState(false);
	const { selectMode, selectModel } = modes;
	const pick = useCallback(
		(mode: ChatModelModeId) => {
			selectMode(mode);
			setMenuOpen(false);
		},
		[selectMode],
	);
	const keepAuto = useCallback(() => selectMode("auto"), [selectMode]);
	const browse = useCallback(() => {
		setMenuOpen(false);
		setCatalogOpen(true);
	}, []);
	const unnamed = namesModel && modes.choice.kind === "mode" && !answering;
	if (unnamed && modes.isLoading) return null;
	const shown =
		answering?.modelName ??
		(unnamed ? t("models.chip.choose", "Choose a model") : modes.label);
	return (
		<>
			<Popover open={menuOpen} onOpenChange={setMenuOpen}>
				<PopoverTrigger asChild>
					<Button
						type="button"
						variant="ghost"
						size="sm"
						aria-label={t(
							"models.chip.label",
							"Model for this chat: {{label}}",
							{
								label: answering
									? `${answering.label} · ${answering.modelName}`
									: shown,
							},
						)}
						className={cn(
							"h-11 max-w-48 shrink-0 gap-1.5 rounded-full bg-muted/60 px-3 text-[13px] font-normal hover:bg-muted sm:h-8",
							menuOpen && "bg-muted",
							className,
						)}
					>
						{ModeIcon && (
							<ModeIcon aria-hidden className="size-3.5 shrink-0 opacity-70" />
						)}
						<span className="truncate">{shown}</span>
						<ChevronDown aria-hidden className="size-3.5 shrink-0 opacity-70" />
					</Button>
				</PopoverTrigger>
				<PopoverContent
					align={align}
					side={side}
					className="z-10000 w-[min(340px,calc(100vw-2rem))] p-1.5"
				>
					<ModeMenuBody
						modes={modes}
						botName={botName}
						onPick={pick}
						onBrowse={browse}
						menuOpen={menuOpen}
					/>
				</PopoverContent>
			</Popover>
			<ModelCatalogDialog
				open={catalogOpen}
				onOpenChange={setCatalogOpen}
				onUseChatModel={selectModel}
				selectedModelId={modes.selectedModelId}
				onKeepAuto={keepAuto}
			/>
		</>
	);
}

/** The mode the chat uses and the model it answers with; none for a model picked by name. */
function modeAnswering(modes: ChatModelModes): ChatModelModeOption | undefined {
	const { choice } = modes;
	if (choice.kind !== "mode") return undefined;
	return modes.options.find((option) => option.id === choice.mode);
}

function ModeMenuBody({
	modes,
	botName,
	onPick,
	onBrowse,
	menuOpen,
}: Readonly<{
	modes: ChatModelModes;
	botName?: string;
	onPick: (mode: ChatModelModeId) => void;
	onBrowse: () => void;
	menuOpen: boolean;
}>) {
	const { t } = useTranslation("chat");
	const custom = modes.choice.kind === "model";
	return (
		<div className="flex flex-col">
			<p className="m-0 px-2.5 pt-2 pb-1 text-xs text-muted-foreground">
				{botName
					? t("models.chip.heading", "How should {{name}} think?", {
							name: botName,
						})
					: t("models.chip.headingAny", "How should your bot think?")}
			</p>
			{custom && (
				<div className="flex min-h-11 items-center gap-2.5 rounded-lg bg-muted/60 px-2.5">
					<Check aria-hidden className="size-4 shrink-0" />
					<span className="min-w-0 flex-1 truncate text-sm font-medium">
						{modes.label}
					</span>
					<span className="shrink-0 text-xs text-muted-foreground">
						{t("models.chip.chosen", "Chosen")}
					</span>
				</div>
			)}
			{modes.options.map((option) => (
				<ModeRow
					key={option.id}
					option={option}
					selected={
						modes.choice.kind === "mode" && modes.choice.mode === option.id
					}
					onPick={onPick}
				/>
			))}
			<Separator className="my-1.5" />
			<button
				type="button"
				onClick={onBrowse}
				className="flex min-h-10 items-center justify-between gap-3 rounded-lg px-2.5 text-left text-sm hover:bg-muted/60 focus-visible:bg-muted/60 focus-visible:outline-none"
			>
				{t("models.chip.browse", "Browse all models")}
				{menuOpen && <CatalogCount />}
			</button>
		</div>
	);
}

function ModeRow({
	option,
	selected,
	onPick,
}: Readonly<{
	option: ChatModelModeOption;
	selected: boolean;
	onPick: (mode: ChatModelModeId) => void;
}>) {
	const Icon = MODE_ICONS[option.id];
	const hints = useModelModeHints();
	return (
		<button
			type="button"
			aria-pressed={selected}
			onClick={() => onPick(option.id)}
			className="flex min-h-14 items-start gap-2.5 rounded-lg px-2.5 py-2 text-left hover:bg-muted/60 focus-visible:bg-muted/60 focus-visible:outline-none"
		>
			<span className="grid size-8 shrink-0 place-items-center rounded-lg bg-muted">
				<Icon aria-hidden className="size-4" />
			</span>
			<span className="flex min-w-0 flex-1 flex-col gap-0.5">
				<span className="truncate text-sm font-medium">
					{option.label}
					<span className="font-normal text-muted-foreground">
						{" · "}
						{option.modelName}
					</span>
				</span>
				<span className="text-xs text-muted-foreground">
					{hints[option.id]}
				</span>
			</span>
			{selected && <Check aria-hidden className="mt-1.5 size-4 shrink-0" />}
		</button>
	);
}

function CatalogCount() {
	const { t } = useTranslation("chat");
	const count = useCatalogModelCount();
	if (count === null) return null;
	return (
		<span className="shrink-0 text-xs text-muted-foreground">
			{t("models.chip.catalogCount", "{{count}} in the catalog", { count })}
		</span>
	);
}
