"use client";

import { useTranslation } from "@flow-like/locales";
import { Check, ChevronDown, ChevronRight, Network } from "lucide-react";
import Link from "next/link";
import { useCallback, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { create } from "zustand";
import { cn } from "../../../lib/utils";
import type { IBot } from "../../../state/backend-state/bot-state";
import { BOTS_ROUTE } from "../../bots-tab/dock-selection";
import type { BotAppearance } from "../../bots/types";
import { BotPinToggle } from "../../home/chat-start/bot-switcher";
import type { StartBot } from "../../home/chat-start/use-start-bots";
import {
	type ChatModelModeId,
	type ChatModelModeOption,
	type ChatModelModes,
	ModelCatalogDialog,
	chatBotTakesModelChoice,
	useCatalogModelCount,
	useChatModelModes,
	useModelModeHints,
} from "../../models";
import { ShellBotFace } from "../shell-bot-face";
import {
	PHONE_ROW,
	PHONE_TITLE_TRIGGER,
	PhoneSheet,
	PhoneSheetLabel,
	PhoneSheetSeparator,
} from "./phone-sheet";

/** The header picker's model catalog, which the composer's "+" sheet opens too. */
export const usePhoneModelCatalog = create<{
	open: boolean;
	setOpen: (open: boolean) => void;
}>((set) => ({
	open: false,
	setOpen: (open) => set({ open }),
}));

/** Who the next chat is with, as the trigger shows it. */
interface PhonePickerBot {
	name: string;
	appearance?: Partial<BotAppearance>;
	bot?: IBot;
}

export interface PhonePickerProps {
	bots: readonly StartBot[];
	selected?: StartBot;
	onPickBot: (bot: StartBot) => void;
	/**
	 * Runs once the sheet has closed after a bot pick, still inside the tap, so it can focus the
	 * composer and the phone raises its keyboard.
	 */
	onBotPicked?: () => void;
}

function BotFace({
	appearance,
	size,
}: Readonly<{ appearance?: Partial<BotAppearance>; size: number }>) {
	return (
		<span
			className="flex shrink-0 items-center justify-center overflow-hidden rounded-full bg-muted"
			style={{ width: size, height: size }}
		>
			<ShellBotFace appearance={appearance} size={size} />
		</span>
	);
}

function PickerTrigger({
	who,
	modeLabel,
	onOpen,
}: Readonly<{
	who: PhonePickerBot;
	modeLabel: string | null;
	onOpen: () => void;
}>) {
	const { t } = useTranslation("nav");
	const label = modeLabel
		? t("mobile.picker.trigger", "Choose bot and model: {{bot}}, {{mode}}", {
				bot: who.name,
				mode: modeLabel,
			})
		: t("mobile.picker.triggerBot", "Choose who you talk to: {{bot}}", {
				bot: who.name,
			});
	return (
		<button
			type="button"
			onClick={onOpen}
			aria-label={label}
			aria-haspopup="dialog"
			className={PHONE_TITLE_TRIGGER}
		>
			<BotFace appearance={who.appearance} size={24} />
			<span className="flex min-w-0 items-baseline gap-1.5 text-[17px] font-semibold">
				<span className="truncate">{who.name}</span>
				{modeLabel && (
					<span className="max-w-30 shrink-2 truncate font-normal text-muted-foreground">
						· {modeLabel}
					</span>
				)}
			</span>
			<ChevronDown
				aria-hidden
				className="size-3.5 shrink-0 text-muted-foreground"
			/>
		</button>
	);
}

function PickerBotRow({
	bot,
	selected,
	onPick,
}: Readonly<{ bot: StartBot; selected: boolean; onPick: () => void }>) {
	return (
		<div
			className={cn(
				"flex shrink-0 items-center rounded-xl",
				selected && "bg-muted",
			)}
		>
			<button
				type="button"
				aria-current={selected || undefined}
				onClick={onPick}
				className="flex min-h-12 min-w-0 flex-1 items-center gap-3 rounded-xl px-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring"
			>
				<BotFace appearance={bot.member.appearance} size={28} />
				<span className="min-w-0 flex-1 truncate text-[15px] font-medium">
					{bot.member.name}
					{bot.member.description && (
						<span className="text-xs font-normal text-muted-foreground">
							{" · "}
							{bot.member.description}
						</span>
					)}
				</span>
			</button>
			<BotPinToggle bot={bot} className="size-11 rounded-xl" />
		</div>
	);
}

function ModeRow({
	option,
	hint,
	selected,
	onPick,
}: Readonly<{
	option: ChatModelModeOption;
	hint: string;
	selected: boolean;
	onPick: (mode: ChatModelModeId) => void;
}>) {
	return (
		<button
			type="button"
			aria-pressed={selected}
			onClick={() => onPick(option.id)}
			className={cn(PHONE_ROW, "min-h-13 py-1.5", selected && "bg-muted")}
		>
			<span className="flex min-w-0 flex-1 flex-col leading-snug">
				<span className="truncate font-medium">
					{option.label}
					<span className="text-xs font-normal text-muted-foreground">
						{" · "}
						{option.modelName}
					</span>
				</span>
				<span className="truncate text-[13px] text-muted-foreground">
					{hint}
				</span>
			</span>
			{selected && <Check aria-hidden />}
		</button>
	);
}

function CatalogRow({ onOpen }: Readonly<{ onOpen: () => void }>) {
	const { t } = useTranslation("nav");
	const count = useCatalogModelCount();
	return (
		<button
			type="button"
			onClick={onOpen}
			className={cn(PHONE_ROW, "mt-1 min-h-12.5 border border-border")}
		>
			<span className="flex-1">
				{t("mobile.picker.catalog", "Model catalog")}
			</span>
			{count !== null && (
				<span className="text-[13px] text-muted-foreground">
					{t("mobile.picker.catalogCount", "{{count}} models", { count })}
				</span>
			)}
			<ChevronRight aria-hidden className="text-muted-foreground" />
		</button>
	);
}

/** How the bot thinks: the profile's modes, a model picked by name, and the way to all models. */
export function PickerModes({
	modes,
	botName,
	onPicked,
	onOpenCatalog,
}: Readonly<{
	modes: ChatModelModes;
	botName: string;
	onPicked: () => void;
	onOpenCatalog: () => void;
}>) {
	const { t } = useTranslation("nav");
	const hints = useModelModeHints();
	const { selectMode } = modes;
	const pick = useCallback(
		(mode: ChatModelModeId) => {
			selectMode(mode);
			onPicked();
		},
		[selectMode, onPicked],
	);
	return (
		<>
			<PhoneSheetLabel>
				{t("mobile.picker.how", "How {{bot}} thinks in this chat", {
					bot: botName,
				})}
			</PhoneSheetLabel>
			{modes.choice.kind === "model" && (
				<div className={cn(PHONE_ROW, "min-h-13 bg-muted py-1.5")}>
					<span className="flex min-w-0 flex-1 flex-col leading-snug">
						<span className="truncate font-medium">{modes.label}</span>
						<span className="text-[13px] text-muted-foreground">
							{t("mobile.picker.fromCatalog", "Picked from the catalog")}
						</span>
					</span>
					<Check aria-hidden />
				</div>
			)}
			{modes.options.map((option) => (
				<ModeRow
					key={option.id}
					option={option}
					hint={hints[option.id]}
					selected={
						modes.choice.kind === "mode" && modes.choice.mode === option.id
					}
					onPick={pick}
				/>
			))}
			<CatalogRow onOpen={onOpenCatalog} />
		</>
	);
}

/**
 * Home's header "{Bot} · {mode} ▾" on a phone: one sheet to pick who the next chat is with, pin
 * bots, pick how the bot thinks, and open the whole model catalog. A chat shows its bot as a pill.
 */
export function PhonePicker({
	bots,
	selected,
	onPickBot,
	onBotPicked,
}: Readonly<PhonePickerProps>) {
	const { t } = useTranslation("nav");
	const modes = useChatModelModes();
	const [sheetOpen, setSheetOpen] = useState(false);
	const keepFocus = useRef(false);
	const pickBot = (bot: StartBot) => {
		onPickBot(bot);
		keepFocus.current = true;
		flushSync(() => setSheetOpen(false));
		onBotPicked?.();
	};
	const catalogOpen = usePhoneModelCatalog((state) => state.open);
	const setCatalogOpen = usePhoneModelCatalog((state) => state.setOpen);
	const who: PhonePickerBot = selected
		? {
				name: selected.member.name,
				appearance: selected.member.appearance,
				bot: selected.member.bot,
			}
		: { name: "" };
	const takesModel = chatBotTakesModelChoice(who.bot);
	const close = useCallback(() => setSheetOpen(false), []);
	const openCatalog = useCallback(() => {
		setSheetOpen(false);
		setCatalogOpen(true);
	}, [setCatalogOpen]);
	const { selectMode } = modes;
	const keepAuto = useCallback(() => selectMode("auto"), [selectMode]);

	return (
		<>
			<PickerTrigger
				who={who}
				modeLabel={takesModel ? modes.label : null}
				onOpen={() => setSheetOpen(true)}
			/>
			<PhoneSheet
				open={sheetOpen}
				onOpenChange={setSheetOpen}
				title={t("mobile.picker.title", "Bot and model")}
				onCloseAutoFocus={(event) => {
					if (!keepFocus.current) return;
					keepFocus.current = false;
					event.preventDefault();
				}}
			>
				<PhoneSheetLabel>{t("mobile.picker.who", "Who")}</PhoneSheetLabel>
				{bots.map((bot) => (
					<PickerBotRow
						key={bot.member.key}
						bot={bot}
						selected={bot.member.key === selected?.member.key}
						onPick={() => pickBot(bot)}
					/>
				))}
				<Link
					href={BOTS_ROUTE}
					onClick={close}
					className={cn(PHONE_ROW, "text-muted-foreground")}
				>
					<Network aria-hidden />
					<span className="flex-1">
						{t("mobile.picker.orgChart", "All bots in the org chart")}
					</span>
					<ChevronRight aria-hidden />
				</Link>
				{takesModel && (
					<>
						<PhoneSheetSeparator />
						<PickerModes
							modes={modes}
							botName={who.name}
							onPicked={close}
							onOpenCatalog={openCatalog}
						/>
					</>
				)}
			</PhoneSheet>
			{takesModel && (
				<ModelCatalogDialog
					open={catalogOpen}
					onOpenChange={setCatalogOpen}
					onUseChatModel={modes.selectModel}
					selectedModelId={modes.selectedModelId}
					onKeepAuto={keepAuto}
				/>
			)}
		</>
	);
}
