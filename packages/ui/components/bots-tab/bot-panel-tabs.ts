import {
	type BotCapability,
	type BotSystemKey,
	type IBot,
	MEMORY_CAPABILITY,
	SYSTEM_BOT_CAPABILITIES,
} from "../../state/backend-state/bot-state";
import { ASSISTANT_BOT_ID } from "../../state/global-chat/global-chat-bots";
import { offersChannels } from "./bot-channels";
import { offersEncryption } from "./bot-encryption";
import { offersEmail } from "./bot-mail";
import { offersTasks } from "./bot-tasks";
import { offersWebhooks } from "./bot-webhooks";
import { hasFlowPilot } from "./editor/bot-draft";

/** The card and the places of the bot's workspace it opens, in order. */
export const BOT_PANEL_TABS = [
	"details",
	"files",
	"data",
	"computer",
	"memory",
	"calendar",
	"mail",
] as const;
export type BotPanelTab = (typeof BOT_PANEL_TABS)[number];
export const DEFAULT_BOT_PANEL_TAB: BotPanelTab = "details";

export function isBotPanelTab(value: string): value is BotPanelTab {
	return (BOT_PANEL_TABS as readonly string[]).includes(value);
}

/** The bot a chat talks to: `null` is Flux, `general` the Assistant without a row. */
export interface BotPanelSubject {
	botId: string | null;
	bot?: IBot;
}

/** Flux and a built-in bot kept only on this computer have no workspace yet. */
export function hasBotWorkspace(bot: Pick<IBot, "system" | "local">): boolean {
	return bot.system === null || (bot.system === "general" && !bot.local);
}

/** The tabs that show the bot's workspace; a bot with either has a workspace to open. */
export function isWorkspaceTab(tab: BotPanelTab): boolean {
	return tab === "files" || tab === "data";
}

export function subjectSystem({
	botId,
	bot,
}: BotPanelSubject): BotSystemKey | null {
	if (bot) return bot.system;
	if (botId === null) return "flux";
	return botId === ASSISTANT_BOT_ID ? "general" : null;
}

/** A row's abilities; a built-in without one has its defaults, a bot that's gone has none. */
export function subjectCapabilities(
	subject: BotPanelSubject,
): readonly BotCapability[] {
	if (subject.bot) return subject.bot.capabilities;
	const system = subjectSystem(subject);
	return system ? SYSTEM_BOT_CAPABILITIES[system] : [];
}

/** FlowPilot bots always remember; every other bot while `memory` is on. */
export function subjectRemembers(subject: BotPanelSubject): boolean {
	const capabilities = subjectCapabilities(subject);
	return (
		capabilities.includes(MEMORY_CAPABILITY) ||
		hasFlowPilot({ system: subjectSystem(subject), capabilities })
	);
}

/** Whose memories the Memory tab lists: Flux remembers per profile, every other bot on its own. */
export function subjectMemoryBotId(subject: BotPanelSubject): string | null {
	if (subjectSystem(subject) === "flux") return null;
	return subject.bot?.id ?? subject.botId;
}

/** A bot that drives a browser or the computer has a screen to watch. */
function usesComputer(capabilities: readonly BotCapability[]): boolean {
	return (
		capabilities.includes("browser_use") ||
		capabilities.includes("computer_use")
	);
}

/** What the Calendar tab can lay over each other for a bot row. */
export interface BotCalendarReach {
	/** Its own events and the connected calendars. */
	events: boolean;
	tasks: boolean;
	/** The dates it remembers, kept in its workspace. */
	memories: boolean;
}

export function botCalendarReach(bot: IBot): BotCalendarReach {
	const subject = { botId: bot.id, bot };
	return {
		events: bot.capabilities.includes("calendar"),
		tasks: bot.capabilities.includes("scheduling"),
		memories:
			subjectRemembers(subject) &&
			hasBotWorkspace(bot) &&
			subjectMemoryBotId(subject) !== ASSISTANT_BOT_ID,
	};
}

/** A bot row other than Flux with a calendar, tasks or memories has something to put in a calendar. */
function offersCalendar(bot: IBot | undefined): boolean {
	if (!bot || bot.system === "flux") return false;
	const reach = botCalendarReach(bot);
	return reach.events || reach.tasks || reach.memories;
}

/**
 * Details always; Files and Data need the ability and a workspace, Computer a browser or computer
 * ability, Memory the ability, Calendar a calendar, tasks or memories.
 */
export function botPanelTabs(subject: BotPanelSubject): BotPanelTab[] {
	const capabilities = subjectCapabilities(subject);
	const workspace = subject.bot !== undefined && hasBotWorkspace(subject.bot);
	const tabs: BotPanelTab[] = ["details"];
	if (workspace && capabilities.includes("storage")) tabs.push("files");
	if (workspace && capabilities.includes("data_studio")) tabs.push("data");
	if (usesComputer(capabilities)) tabs.push("computer");
	if (subjectRemembers(subject)) tabs.push("memory");
	if (offersCalendar(subject.bot)) tabs.push("calendar");
	if (subject.bot && offersEmail(subject.bot)) tabs.push("mail");
	return tabs;
}

/** The sections of the card that open a page of their own, in the card's order. */
export const BOT_DETAIL_PAGES = [
	"abilities",
	"approvals",
	"asking",
	"projects",
	"encryption",
	"tasks",
	"email",
	"webhooks",
	"channels",
	"exchanges",
] as const;
export type BotDetailPage = (typeof BOT_DETAIL_PAGES)[number];

/** What `?panel=` names: the card (`details`), a place of the bot's workspace or a section's page. */
export type BotPanelPage = BotPanelTab | BotDetailPage;

export function isBotDetailPage(value: string): value is BotDetailPage {
	return (BOT_DETAIL_PAGES as readonly string[]).includes(value);
}

export function isBotPanelPage(value: string): value is BotPanelPage {
	return isBotPanelTab(value) || isBotDetailPage(value);
}

/**
 * Every bot lists its abilities; the other pages need a bot row other than Flux, and the ones an
 * ability brings need that ability.
 */
export function botDetailPages(subject: BotPanelSubject): BotDetailPage[] {
	const { bot } = subject;
	const pages: BotDetailPage[] = ["abilities"];
	if (!bot || bot.system === "flux") return pages;
	pages.push("approvals", "asking", "projects");
	if (offersEncryption(bot)) pages.push("encryption");
	if (offersTasks(bot)) pages.push("tasks");
	if (offersEmail(bot)) pages.push("email");
	if (offersWebhooks(bot)) pages.push("webhooks");
	if (offersChannels(bot)) pages.push("channels");
	pages.push("exchanges");
	return pages;
}

/** The page on screen: the one asked for while the bot has it, else the card; `null` keeps it closed. */
export function shownBotPanelPage(
	requested: BotPanelPage | null,
	subject: BotPanelSubject,
): BotPanelPage | null {
	if (requested === null) return null;
	const pages: readonly BotPanelPage[] = [
		...botPanelTabs(subject),
		...botDetailPages(subject),
	];
	return pages.includes(requested) ? requested : DEFAULT_BOT_PANEL_TAB;
}
