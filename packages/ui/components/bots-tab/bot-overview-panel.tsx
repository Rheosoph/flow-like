"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ArrowLeftIcon,
	ArrowUpRightIcon,
	BrainIcon,
	CalendarDaysIcon,
	CopyIcon,
	EllipsisIcon,
	FolderOpenIcon,
	type LucideIcon,
	MailIcon,
	MonitorSmartphoneIcon,
	NetworkIcon,
	Table2Icon,
	XIcon,
} from "lucide-react";
import Link from "next/link";
import { type ReactNode, useMemo } from "react";
import type { IBot } from "../../state/backend-state/bot-state";
import { BotAvatar } from "../bots/bot-avatar";
import { useChatBotReaction } from "../global-chat/chat-bot-reaction";
import type { GlobalChatBotView } from "../global-chat/use-global-chat-bot";
import { Button } from "../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { BotCalendarPane } from "./bot-calendar";
import { BotComputerPane } from "./bot-computer-pane";
import {
	BotDetailPageContent,
	BotDetails,
	type BotPanelActions,
	useBotRunsOn,
} from "./bot-details";
import { useBotPresenceText, useBotStatusText } from "./bot-labels";
import { PanelPageBar } from "./bot-panel-rows";
import {
	type BotPanelPage,
	type BotPanelTab,
	DEFAULT_BOT_PANEL_TAB,
	isBotDetailPage,
	isWorkspaceTab,
	subjectMemoryBotId,
} from "./bot-panel-tabs";
import { useBotWorkspaceEntry } from "./bot-workspace-link";
import {
	BotDataPane,
	BotFilesPane,
	BotMemoryPane,
} from "./bot-workspace-panes";
import { StatusDot } from "./crew-section";
import type { DockPanelLayout } from "./crew-split-layout";
import { BOTS_ROUTE } from "./dock-selection";
import { hasFixedLocation } from "./editor/bot-draft";
import { useDuplicateBot } from "./editor/use-bot-editor-submit";
import { BotMailPane } from "./mail/bot-mail-pane";
import { SwipeBackLayer } from "./swipe-back-layer";

type Place = Exclude<BotPanelTab, "details">;

const PLACE_ICONS: Readonly<Record<Place, LucideIcon>> = {
	files: FolderOpenIcon,
	data: Table2Icon,
	computer: MonitorSmartphoneIcon,
	memory: BrainIcon,
	calendar: CalendarDaysIcon,
	mail: MailIcon,
};

const ROUND = "size-9 rounded-full text-muted-foreground";

/** The places of the bot's workspace beside its card, the page on screen and how to switch. */
export interface BotPanelPages {
	places: readonly BotPanelTab[];
	shown: BotPanelPage;
	onChange: (page: BotPanelPage) => void;
}

function useBotPanelPageLabels(): Readonly<Record<BotPanelPage, string>> {
	const { t } = useTranslation("bots");
	return useMemo(
		() => ({
			details: t("workspace.tabs.details", "Details"),
			files: t("workspace.tabs.files", "Files"),
			data: t("workspace.tabs.data", "Data"),
			computer: t("workspace.tabs.computer", "Computer"),
			memory: t("workspace.tabs.memory", "Memory"),
			calendar: t("workspace.tabs.calendar", "Calendar"),
			mail: t("workspace.tabs.mail", "Mail"),
			abilities: t("panel.details.abilities", "Abilities"),
			approvals: t("panel.grants.title", "Allowed actions"),
			asking: t("panel.card.asking", "Asking other bots"),
			projects: t("panel.card.projects", "In your projects"),
			encryption: t("panel.card.encryption", "Encrypted chats"),
			tasks: t("panel.tasks.title", "Tasks"),
			email: t("panel.mail.addressTitle", "Email address"),
			webhooks: t("panel.webhooks.title", "Webhooks"),
			channels: t("panel.channels.title", "Channels"),
			exchanges: t("exchange.title", "Talked with"),
		}),
		[t],
	);
}

function RoundButton({
	label,
	onClick,
	children,
}: Readonly<{ label: string; onClick: () => void; children: ReactNode }>) {
	return (
		<Button
			type="button"
			variant="ghost"
			size="icon"
			className={ROUND}
			onClick={onClick}
			aria-label={label}
			title={label}
		>
			{children}
		</Button>
	);
}

function WorkspaceItem({ bot, name }: Readonly<{ bot: IBot; name: string }>) {
	const { t } = useTranslation("bots");
	const entry = useBotWorkspaceEntry(bot, name);
	if (!entry.shown) return null;
	const label = t("panel.openWorkspace", "Open workspace");
	if (entry.href) {
		return (
			<DropdownMenuItem asChild>
				<Link href={entry.href}>
					<ArrowUpRightIcon aria-hidden />
					{label}
				</Link>
			</DropdownMenuItem>
		);
	}
	return (
		<DropdownMenuItem disabled={entry.busy} onSelect={() => void entry.open()}>
			<ArrowUpRightIcon aria-hidden />
			{label}
		</DropdownMenuItem>
	);
}

function DuplicateItem({
	bot,
	actions,
}: Readonly<{ bot: IBot; actions: BotPanelActions }>) {
	const { t } = useTranslation("bots");
	const duplicateBot = useDuplicateBot();
	if (!duplicateBot) return null;
	const duplicate = async () => {
		const copy = await duplicateBot(bot);
		if (copy) actions.onDuplicated?.(copy);
	};
	return (
		<DropdownMenuItem onSelect={() => void duplicate()}>
			<CopyIcon aria-hidden />
			{t("editor.actions.duplicate", "Duplicate")}
		</DropdownMenuItem>
	);
}

/** The workspace app, a copy of the bot and the org chart, out of the card's way. */
function MoreMenu({
	view,
	places,
	actions,
}: Readonly<{
	view: GlobalChatBotView;
	places: readonly BotPanelTab[];
	actions: BotPanelActions;
}>) {
	const { t } = useTranslation("bots");
	const { bot, name } = view;
	const label = t("panel.card.more", "More for {{name}}", { name });
	return (
		<DropdownMenu>
			<DropdownMenuTrigger asChild>
				<Button
					type="button"
					variant="ghost"
					size="icon"
					className={ROUND}
					aria-label={label}
					title={label}
				>
					<EllipsisIcon aria-hidden />
				</Button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align="end" className="min-w-52">
				{bot && places.some(isWorkspaceTab) && (
					<WorkspaceItem bot={bot} name={name} />
				)}
				{bot && <DuplicateItem bot={bot} actions={actions} />}
				<DropdownMenuItem asChild>
					<Link href={BOTS_ROUTE}>
						<NetworkIcon aria-hidden />
						{t("chats.orgChart", "Org chart")}
					</Link>
				</DropdownMenuItem>
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

/** Online or not and where, under the name; a built-in bot is simply there. */
function StatusLine({ bot }: Readonly<{ bot: IBot }>) {
	const presenceText = useBotPresenceText();
	const statusText = useBotStatusText();
	const runsOn = useBotRunsOn(bot);
	const { presence } = runsOn;
	const cloud = !bot.local && bot.location === "server";
	const text = presence
		? `${presenceText(presence.state)} · ${runsOn.label}`
		: cloud
			? statusText(null, "server").label
			: runsOn.label;
	return (
		<p className="flex max-w-full items-center justify-center gap-2 text-sm text-muted-foreground">
			{(presence || cloud) && (
				<StatusDot muted={presence ? presence.state !== "online" : false} />
			)}
			<span className="truncate">{text}</span>
		</p>
	);
}

function Hero({ view }: Readonly<{ view: GlobalChatBotView }>) {
	const reaction = useChatBotReaction(view.botId);
	const { bot } = view;
	return (
		<div className="flex flex-col items-center gap-1 text-center">
			<span className="relative flex h-20 w-full items-end justify-center">
				<span
					aria-hidden
					className="absolute bottom-0.5 left-1/2 h-2.5 w-12 -translate-x-1/2 rounded-full bg-muted blur-sm"
				/>
				<BotAvatar
					appearance={view.appearance}
					expression={reaction.expression}
					expressionOverridesState={reaction.expressionOverridesState}
					agentState={reaction.agentState}
					size={76}
					decorative
					className="relative"
				/>
			</span>
			<h2 className="mt-2 max-w-full truncate text-xl font-semibold tracking-tight">
				{view.name}
			</h2>
			{bot && !hasFixedLocation(bot.system) && <StatusLine bot={bot} />}
		</div>
	);
}

/** The places of the bot's workspace as round buttons under its name. */
function Places({
	name,
	places,
	labels,
	onOpen,
}: Readonly<{
	name: string;
	places: readonly BotPanelTab[];
	labels: Readonly<Record<BotPanelPage, string>>;
	onOpen: (page: BotPanelPage) => void;
}>) {
	const { t } = useTranslation("bots");
	const shown = places.filter((place): place is Place => place !== "details");
	if (shown.length === 0) return null;
	return (
		<nav
			aria-label={t("panel.card.places", "{{name}}'s workspace", { name })}
			className="mt-5 flex justify-center gap-1"
		>
			{shown.map((place) => {
				const Icon = PLACE_ICONS[place];
				return (
					<button
						key={place}
						type="button"
						onClick={() => onOpen(place)}
						className="group flex w-0 max-w-18 flex-1 flex-col items-center gap-1.5 rounded-xl py-1 text-xs text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
					>
						<span className="grid size-12 place-items-center rounded-full border bg-card text-foreground transition-colors group-hover:bg-muted">
							<Icon className="size-5" aria-hidden />
						</span>
						<span className="max-w-full truncate">{labels[place]}</span>
					</button>
				);
			})}
		</nav>
	);
}

function PlacePane({
	place,
	view,
	actions,
	onChange,
}: Readonly<{
	place: BotPanelTab;
	view: GlobalChatBotView;
	actions: BotPanelActions;
	onChange: (page: BotPanelPage) => void;
}>) {
	const { bot, name } = view;
	if (place === "calendar" && bot) {
		return (
			<BotCalendarPane
				key={bot.id}
				bot={bot}
				name={name}
				onEdit={actions.onEdit}
				onTab={onChange}
			/>
		);
	}
	if (place === "memory") {
		return (
			<BotMemoryPane
				key={view.botId ?? "flux"}
				botId={subjectMemoryBotId(view)}
				bot={bot}
				embeddingModel={bot?.embedding_model}
				name={name}
			/>
		);
	}
	if (place === "files" && bot)
		return <BotFilesPane key={bot.id} bot={bot} name={name} />;
	if (place === "data" && bot)
		return <BotDataPane key={bot.id} bot={bot} name={name} />;
	if (place === "mail" && bot)
		return <BotMailPane key={bot.id} bot={bot} name={name} />;
	if (place === "computer" && bot)
		return <BotComputerPane key={bot.id} bot={bot} name={name} />;
	return null;
}

/** A page over the card: back to the card at the top left, its title in the middle. */
function PanelPage({
	page,
	view,
	actions,
	sheet,
	labels,
	onBack,
	onClose,
	onChange,
}: Readonly<{
	page: BotPanelPage;
	view: GlobalChatBotView;
	actions: BotPanelActions;
	sheet: boolean;
	labels: Readonly<Record<BotPanelPage, string>>;
	onBack: () => void;
	onClose: () => void;
	onChange: (page: BotPanelPage) => void;
}>) {
	const { t } = useTranslation("bots");
	const backLabel = t("panel.card.back", "Back to {{name}}", {
		name: view.name,
	});
	return (
		<div
			data-slot="bot-panel-page"
			className="flex h-full min-h-0 flex-col bg-background"
		>
			<PanelPageBar
				back={view.name}
				backLabel={backLabel}
				title={labels[page]}
				onBack={onBack}
				trailing={
					!sheet && (
						<RoundButton
							label={t("panel.close", "Close details")}
							onClick={onClose}
						>
							<XIcon aria-hidden />
						</RoundButton>
					)
				}
			/>
			{isBotDetailPage(page) ? (
				<div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto overscroll-contain px-4 pt-2 pb-8">
					<BotDetailPageContent page={page} view={view} actions={actions} />
				</div>
			) : (
				<div className="flex min-h-0 flex-1 flex-col">
					<PlacePane
						place={page}
						view={view}
						actions={actions}
						onChange={onChange}
					/>
				</div>
			)}
		</div>
	);
}

/**
 * A bot's card: its portrait, name and where it runs, the places of its workspace, then one row
 * per section with its current answer. A place or a section opens as a page over the card; back
 * or a swipe from the page's edge returns to the card. Beside the chat the panel closes; as a
 * sheet over the chat it goes back to it and carries the surface's own buttons (`trailing`).
 */
export function BotOverviewPanel({
	id,
	view,
	layout,
	pages,
	actions,
	trailing,
	onClose,
}: Readonly<{
	id: string;
	view: GlobalChatBotView;
	layout: DockPanelLayout;
	pages: BotPanelPages;
	actions: BotPanelActions;
	trailing?: ReactNode;
	onClose: () => void;
}>) {
	const { t } = useTranslation("bots");
	const labels = useBotPanelPageLabels();
	const sheet = layout === "sheet";
	const onCard = pages.shown === DEFAULT_BOT_PANEL_TAB;
	const closeLabel = sheet
		? t("panel.back", "Back to the chat")
		: t("panel.close", "Close details");
	const { bot } = view;
	return (
		<section
			id={id}
			aria-label={t("panel.label", "About {{name}}", { name: view.name })}
			className="relative flex h-full min-h-0 min-w-0 flex-col overflow-hidden bg-background"
		>
			<div
				className="flex min-h-0 flex-1 flex-col"
				inert={!onCard || undefined}
			>
				<div className="flex h-12 shrink-0 items-center gap-0.5 px-1.5">
					{sheet && (
						<RoundButton label={closeLabel} onClick={onClose}>
							<ArrowLeftIcon aria-hidden />
						</RoundButton>
					)}
					<div className="ml-auto flex items-center gap-0.5">
						{trailing}
						{bot && actions.onEdit && (
							<Button
								type="button"
								variant="ghost"
								className="h-9 rounded-full px-3 text-[0.9375rem] font-medium text-primary hover:text-primary"
								onClick={() => actions.onEdit?.(bot)}
							>
								{t("panel.card.edit", "Edit")}
							</Button>
						)}
						<MoreMenu view={view} places={pages.places} actions={actions} />
						{!sheet && (
							<RoundButton label={closeLabel} onClick={onClose}>
								<XIcon aria-hidden />
							</RoundButton>
						)}
					</div>
				</div>
				<div className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 pb-8">
					<Hero view={view} />
					<Places
						name={view.name}
						places={pages.places}
						labels={labels}
						onOpen={pages.onChange}
					/>
					<div className="mt-6">
						<BotDetails view={view} actions={actions} onOpen={pages.onChange} />
					</div>
				</div>
			</div>
			{!onCard && (
				<SwipeBackLayer
					key={pages.shown}
					onBack={() => pages.onChange(DEFAULT_BOT_PANEL_TAB)}
					className="bg-background"
				>
					{(back) => (
						<PanelPage
							page={pages.shown}
							view={view}
							actions={actions}
							sheet={sheet}
							labels={labels}
							onBack={back}
							onClose={onClose}
							onChange={pages.onChange}
						/>
					)}
				</SwipeBackLayer>
			)}
		</section>
	);
}
