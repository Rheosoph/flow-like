"use client";

import { useTranslation } from "@flow-like/locales";
import { Check, ChevronDown, Network, PinIcon, Plus } from "lucide-react";
import dynamic from "next/dynamic";
import Link from "next/link";
import { useCallback, useRef, useState } from "react";
import { toast } from "sonner";
import { usePinnedBots, useSetBotPinned } from "../../../hooks/use-pins";
import { emitGuideEvent } from "../../../lib/guide/guide-events";
import { cn } from "../../../lib/utils";
import type { IBot } from "../../../state/backend-state/bot-state";
import { useCrewAccount } from "../../bots-tab/crew-data";
import { BOTS_ROUTE } from "../../bots-tab/dock-selection";
import { BotAvatar } from "../../bots/bot-avatar";
import { Button } from "../../ui/button";
import { Popover, PopoverContent, PopoverTrigger } from "../../ui/popover";
import { Separator } from "../../ui/separator";
import type { StartBot } from "./use-start-bots";

const BotEditorDialog = dynamic(
	() =>
		import("../../bots-tab/editor").then((module) => module.BotEditorDialog),
	{ ssr: false },
);

const ROW_CLASS =
	"flex min-h-9 w-full items-center gap-2.5 rounded-md px-2.5 text-left text-sm transition-colors hover:bg-muted/60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";

function SmallBotAvatar({
	bot,
	size,
}: Readonly<{ bot: StartBot; size: number }>) {
	return (
		<BotAvatar
			appearance={bot.member.appearance}
			size={size}
			animated={false}
			decorative
			className="shrink-0 [&_.fl-bot-badges]:hidden"
		/>
	);
}

export function BotPinToggle({
	bot,
	className,
}: Readonly<{ bot: StartBot; className?: string }>) {
	const { t } = useTranslation("chat");
	const pinned = usePinnedBots().isPinned(bot.pinKey);
	const setPinned = useSetBotPinned();
	const name = bot.member.name;
	const toggle = useCallback(() => {
		setPinned.mutate(
			{ key: bot.pinKey, pinned: !pinned },
			{
				onError: () =>
					toast.error(
						t("start.bots.pinFailed", "Couldn't change the pin. Try again."),
					),
			},
		);
	}, [setPinned, bot.pinKey, pinned, t]);
	return (
		<Button
			type="button"
			variant="ghost"
			size="icon"
			aria-pressed={pinned}
			aria-label={
				pinned
					? t("start.bots.unpin", "Unpin {{name}}", { name })
					: t("start.bots.pin", "Pin {{name}}", { name })
			}
			disabled={setPinned.isPending}
			onClick={toggle}
			className={cn(
				"size-8 shrink-0 text-muted-foreground",
				pinned && "text-primary",
				className,
			)}
		>
			<PinIcon className={cn("size-4", pinned && "fill-current")} aria-hidden />
		</Button>
	);
}

function BotRow({
	bot,
	selected,
	onPick,
}: Readonly<{ bot: StartBot; selected: boolean; onPick: () => void }>) {
	return (
		<li className="flex min-w-0 items-center gap-1 rounded-md hover:bg-muted/60">
			<button
				type="button"
				className={cn(
					ROW_CLASS,
					"min-h-12 w-auto min-w-0 flex-1 hover:bg-transparent",
				)}
				aria-current={selected || undefined}
				onClick={onPick}
			>
				<SmallBotAvatar bot={bot} size={28} />
				<span className="flex min-w-0 flex-1 flex-col leading-tight">
					<span className="truncate font-medium">{bot.member.name}</span>
					{bot.member.description && (
						<span className="truncate text-xs text-muted-foreground">
							{bot.member.description}
						</span>
					)}
				</span>
				<Check
					className={cn("size-4 shrink-0", !selected && "invisible")}
					aria-hidden
				/>
			</button>
			<BotPinToggle bot={bot} />
		</li>
	);
}

export interface BotSwitcherProps {
	bots: readonly StartBot[];
	selected?: StartBot;
	onSelect: (key: string) => void;
	/** Runs once the list has closed after a bot pick, in place of focusing the trigger again. */
	onBotPicked?: () => void;
}

/** The start page's "who you talk to": the profile's bots, each pinnable, and a new one. */
export function BotSwitcher({
	bots,
	selected,
	onSelect,
	onBotPicked,
}: Readonly<BotSwitcherProps>) {
	const { t } = useTranslation("chat");
	const canCreate = useCrewAccount().mode !== "guest";
	const [open, setOpen] = useState(false);
	const [creating, setCreating] = useState(false);
	const picked = useRef(false);
	const pick = useCallback(
		(key: string) => {
			onSelect(key);
			emitGuideEvent("bots:chat-opened");
			picked.current = true;
			setOpen(false);
		},
		[onSelect],
	);
	const afterClose = useCallback(
		(event: Event) => {
			if (!picked.current) return;
			picked.current = false;
			if (!onBotPicked) return;
			event.preventDefault();
			onBotPicked();
		},
		[onBotPicked],
	);
	const openSaved = useCallback((bot: IBot) => onSelect(bot.id), [onSelect]);

	return (
		<>
			<Popover open={open} onOpenChange={setOpen}>
				<PopoverTrigger asChild>
					<Button
						type="button"
						variant="ghost"
						className="h-10 gap-2 px-2.5 text-base font-semibold"
						data-guide="bot-switcher"
						aria-label={t("start.bots.trigger", "Choose who you talk to")}
						disabled={!selected}
					>
						{selected && <SmallBotAvatar bot={selected} size={24} />}
						<span className="max-w-48 truncate">{selected?.member.name}</span>
						<ChevronDown className="size-4 text-muted-foreground" aria-hidden />
					</Button>
				</PopoverTrigger>
				<PopoverContent
					align="start"
					className="w-80 p-1.5"
					onCloseAutoFocus={afterClose}
				>
					<p className="px-2.5 pb-1.5 pt-2 text-xs text-muted-foreground">
						{t("start.bots.heading", "Talk to")}
					</p>
					<ul className="max-h-[min(24rem,60dvh)] space-y-0.5 overflow-x-hidden overflow-y-auto">
						{bots.map((bot) => (
							<BotRow
								key={bot.member.key}
								bot={bot}
								selected={bot.member.key === selected?.member.key}
								onPick={() => pick(bot.member.key)}
							/>
						))}
					</ul>
					<Separator className="my-1.5" />
					<Link
						href={BOTS_ROUTE}
						className={ROW_CLASS}
						onClick={() => setOpen(false)}
					>
						<Network className="size-4 text-muted-foreground" aria-hidden />
						{t("bots:chats.orgChart", "Org chart")}
					</Link>
					{canCreate && (
						<button
							type="button"
							className={ROW_CLASS}
							onClick={() => {
								setOpen(false);
								setCreating(true);
							}}
						>
							<Plus className="size-4 text-muted-foreground" aria-hidden />
							{t("start.bots.new", "New bot")}
						</button>
					)}
				</PopoverContent>
			</Popover>
			{creating && (
				<BotEditorDialog
					open={creating}
					onOpenChange={setCreating}
					botId={null}
					onSaved={openSaved}
					onDuplicated={openSaved}
				/>
			)}
		</>
	);
}
