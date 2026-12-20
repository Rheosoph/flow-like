"use client";

import { useTranslation } from "@flow-like/locales";
import {
	AlarmClockIcon,
	BrainIcon,
	CloudUploadIcon,
	CpuIcon,
	FolderKanbanIcon,
	GaugeIcon,
	HardDriveIcon,
	Loader2Icon,
	LockIcon,
	type LucideIcon,
	MailIcon,
	MessagesSquareIcon,
	ShieldCheckIcon,
	ShieldQuestionIcon,
	SparklesIcon,
	UsersIcon,
	WaypointsIcon,
	WebhookIcon,
	XIcon,
} from "lucide-react";
import { useMemo, useState } from "react";
import { useAccountDevices } from "../../hooks/use-account-devices";
import { botPresence, useBotPresence } from "../../hooks/use-bot-presence";
import { useRunningBotTurn } from "../../hooks/use-bot-turn";
import {
	useBotApps,
	useBotMailAddress,
	useBotWebhooks,
} from "../../hooks/use-bots";
import { formatRelativeTime } from "../../lib/date";
import {
	type BotCapability,
	FLOWPILOT_CAPABILITY,
	type IBot,
	type IBotPresence,
} from "../../state/backend-state/bot-state";
import type { GlobalChatBotView } from "../global-chat/use-global-chat-bot";
import { Button } from "../ui/button";
import { BotAppAccess } from "./bot-app-restrictions";
import { BotChannels, useChannelsAvailable } from "./bot-channels";
import { BotEncryption } from "./bot-encryption";
import {
	BOT_LOCATION_ICONS,
	useBotCapabilityLabel,
	useBotLocationText,
	useBotPresenceText,
} from "./bot-labels";
import { BotEmailAddress } from "./bot-mail";
import { BotNotifications } from "./bot-notifications";
import {
	PanelGroup,
	PanelLinkRow,
	PanelPageIntro,
	PanelRow,
} from "./bot-panel-rows";
import {
	type BotDetailPage,
	botDetailPages,
	subjectCapabilities,
	subjectRemembers,
	subjectSystem,
} from "./bot-panel-tabs";
import {
	BotExchanges,
	BotPermissions,
	useBotAskingCount,
	useBotExchangeCount,
} from "./bot-permissions";
import { BotTasks, useBotActiveTaskCount } from "./bot-tasks";
import {
	AutoApproveRow,
	BotToolGrants,
	useBotGrantSummary,
} from "./bot-tool-grants";
import { BotUsageDialog } from "./bot-usage";
import { BotWebhooks } from "./bot-webhooks";
import { useBotHostStatus } from "./device-host-status";
import {
	BOT_CAPABILITY_GROUPS,
	BOT_CAPABILITY_ICONS,
	type BotCapabilityGroupId,
} from "./editor/bot-capability-groups";
import { hasFixedLocation, hasFlowPilot } from "./editor/bot-draft";
import {
	useBotEmbeddingModelOptions,
	useBotModelOptions,
} from "./editor/steps/use-bot-models";

/** What the bot's card can start; each is offered only where it applies. */
export interface BotPanelActions {
	/** Opens the bot's settings. */
	onEdit?: (bot: IBot) => void;
	/** Gets the copy Duplicate made. */
	onDuplicated?: (copy: IBot) => void;
	/** Set while bots on this device can move to the signed-in account. */
	onMove?: (bot: IBot) => void;
	/** Opens a conversation in the chat dock. */
	onOpenConversation?: (conversationId: string) => void;
}

/** Where a bot runs, said in a line and a hint, with the host's presence where one reports it. */
export interface BotRunsOn {
	icon: LucideIcon;
	label: string;
	hint?: string;
	presence: IBotPresence | null;
}

export function useBotRunsOn(bot: IBot): BotRunsOn {
	const { t } = useTranslation("bots");
	const locationText = useBotLocationText();
	const presenceText = useBotPresenceText();
	const hostStatus = useBotHostStatus();
	const onDevice =
		!bot.local && bot.location === "device" && Boolean(bot.device_id);
	const { devices } = useAccountDevices(onDevice);
	const hosted = !bot.local && !bot.system && bot.location !== "server";
	const reports = useBotPresence(hosted).data;
	if (bot.local) {
		return {
			icon: HardDriveIcon,
			label: t("local.location.label", "This computer"),
			hint: t(
				"local.location.description",
				"Runs in the desktop app on this computer while the app is open",
			),
			presence: null,
		};
	}
	const presence = hosted ? botPresence(bot, reports) : null;
	const seen =
		presence &&
		(presence.last_seen_at && presence.state !== "online"
			? t("panel.card.presence", "{{state}}, last seen {{when}}", {
					state: presenceText(presence.state),
					when: formatRelativeTime(presence.last_seen_at, "long", ""),
				})
			: presenceText(presence.state));
	const location = locationText(bot.location);
	const device = onDevice
		? devices?.find((entry) => entry.device_id === bot.device_id)
		: undefined;
	if (device) {
		const name = device.display_name || device.name;
		const host = hostStatus(device.bot_host_seen_at);
		const hostNote =
			presence?.state === "online" && host.state === "ready"
				? undefined
				: host.label;
		return {
			icon: BOT_LOCATION_ICONS.device,
			label:
				bot.execution_mode === "docker"
					? t("panel.details.dockerOnDevice", "Docker on {{device}}", {
							device: name,
						})
					: t("panel.details.onDevice", "On {{device}}", { device: name }),
			hint: [seen, hostNote].filter(Boolean).join(" · "),
			presence,
		};
	}
	return {
		icon: BOT_LOCATION_ICONS[bot.location],
		label: location.label,
		hint: seen || location.description,
		presence,
	};
}

export function RunsOnRow({ bot }: Readonly<{ bot: IBot }>) {
	const runsOn = useBotRunsOn(bot);
	return (
		<PanelRow icon={runsOn.icon} label={runsOn.label} hint={runsOn.hint} />
	);
}

function LocalAccountNotice({
	bot,
	onMove,
}: Readonly<{ bot: IBot; onMove: BotPanelActions["onMove"] }>) {
	const { t } = useTranslation("bots");
	const title = t("local.accountNotice.title", "Not connected to your account");
	return (
		<section aria-label={title} className="rounded-xl border bg-card p-3.5">
			<div className="flex items-start gap-3">
				<span className="grid size-8 shrink-0 place-items-center rounded-lg bg-muted text-muted-foreground">
					<HardDriveIcon className="size-4" aria-hidden />
				</span>
				<div className="min-w-0 space-y-1.5">
					<p className="text-[0.9375rem] font-medium">{title}</p>
					<p className="text-[0.8125rem] leading-relaxed text-muted-foreground">
						{t(
							"local.accountNotice.description",
							"This bot is saved only on this computer. Bots in your account can't find or message it.",
						)}
					</p>
					<p className="text-[0.8125rem] leading-relaxed text-muted-foreground">
						{t(
							"local.accountNotice.moveHint",
							"Move it to your account to connect it with your other bots. It will still run in the desktop app.",
						)}
					</p>
					{onMove && (
						<Button
							type="button"
							variant="outline"
							size="sm"
							className="mt-1 h-auto min-h-8 whitespace-normal text-left"
							onClick={() => onMove(bot)}
						>
							<CloudUploadIcon aria-hidden />
							{t("move.intro.action", "Move to your account")}
						</Button>
					)}
				</div>
			</div>
		</section>
	);
}

/** The turn the bot works on without a chat window, with the way to stop it. */
function BotWorking({ bot }: Readonly<{ bot: IBot }>) {
	const { t } = useTranslation("bots");
	const { turn, waiting, cancel, cancelling } = useRunningBotTurn(bot.id);
	if (!turn && waiting) {
		return (
			<div
				data-slot="bot-waiting"
				className="flex min-h-11 items-center gap-2.5 rounded-xl border bg-card py-1.5 pr-1.5 pl-3.5 text-[0.9375rem]"
			>
				<ShieldQuestionIcon
					className="size-4 shrink-0 text-primary"
					aria-hidden
				/>
				<output className="min-w-0 flex-1 font-medium">
					{t("panel.waitingForYou", "Waiting for you")}
				</output>
			</div>
		);
	}
	if (!turn) return null;
	return (
		<div
			data-slot="bot-working"
			className="flex min-h-11 items-center gap-2.5 rounded-xl border bg-card py-1.5 pr-1.5 pl-3.5 text-[0.9375rem]"
		>
			<Loader2Icon
				className="size-4 shrink-0 animate-spin text-muted-foreground"
				aria-hidden
			/>
			<output className="min-w-0 flex-1 font-medium">
				{t("panel.working", "Working…")}
			</output>
			<Button
				type="button"
				variant="ghost"
				size="sm"
				className="h-8 px-3"
				disabled={cancelling}
				onClick={() => void cancel()}
			>
				<XIcon aria-hidden />
				{t("panel.cancelTurn", "Cancel")}
			</Button>
		</div>
	);
}

function ModelName({ id }: Readonly<{ id: string }>) {
	const { t } = useTranslation("bots");
	const { options, isLoading } = useBotModelOptions();
	const option = options.find((item) => item.id === id);
	if (option) return option.label;
	return isLoading
		? "…"
		: t("editor.brain.unknownModel", "Unknown model ({{id}})", { id });
}

function MemoryModelName({ id }: Readonly<{ id: string }>) {
	const { t } = useTranslation("bots");
	const { options, isLoading } = useBotEmbeddingModelOptions();
	const option = options.find((item) => item.id === id);
	if (option) return option.label;
	return isLoading
		? "…"
		: t("editor.brain.unknownModel", "Unknown model ({{id}})", { id });
}

function ModelRows({ view }: Readonly<{ view: GlobalChatBotView }>) {
	const { t } = useTranslation("bots");
	const model = view.bot?.model;
	const embeddingModel = view.bot?.embedding_model;
	const fallbacks = model?.fallbacks.length ?? 0;
	return (
		<>
			<PanelRow
				icon={CpuIcon}
				label={t("editor.brain.primary", "Model")}
				hint={
					fallbacks > 0
						? t("panel.details.fallbacks", "Then {{count}} fallbacks", {
								count: fallbacks,
								defaultValue_one: "Then {{count}} fallback",
							})
						: undefined
				}
				value={
					model?.primary ? (
						<ModelName id={model.primary} />
					) : (
						t("editor.brain.automatic", "Automatic")
					)
				}
			/>
			{subjectRemembers(view) && (
				<PanelRow
					icon={BrainIcon}
					label={t("editor.brain.memoryModel", "Memory model")}
					value={
						embeddingModel ? (
							<MemoryModelName id={embeddingModel} />
						) : (
							t("editor.brain.memoryHost", "Let the host choose")
						)
					}
				/>
			)}
		</>
	);
}

/** A FlowPilot bot shows the one ability that is always on; every other bot its own. */
function shownAbilities(view: GlobalChatBotView): {
	abilities: readonly BotCapability[];
	flowPilot: boolean;
} {
	const capabilities = subjectCapabilities(view);
	const flowPilot = hasFlowPilot({
		system: subjectSystem(view),
		capabilities,
	});
	return {
		abilities: flowPilot ? [FLOWPILOT_CAPABILITY] : capabilities,
		flowPilot,
	};
}

const ABILITY_PREVIEW = 4;

function AbilitiesRow({
	view,
	onOpen,
}: Readonly<{ view: GlobalChatBotView; onOpen: () => void }>) {
	const { t } = useTranslation("bots");
	const label = useBotCapabilityLabel();
	const { abilities, flowPilot } = shownAbilities(view);
	const names = abilities.slice(0, ABILITY_PREVIEW).map(label).join(", ");
	const rest = abilities.length - ABILITY_PREVIEW;
	let hint = names;
	if (flowPilot)
		hint = `${names} · ${t("editor.abilities.flowpilot.badge", "Always on")}`;
	else if (abilities.length === 0)
		hint = t("editor.preview.noCapabilities", "No abilities yet");
	else if (rest > 0)
		hint = t("panel.card.abilitiesMore", "{{list}} and {{rest}} more", {
			list: names,
			rest,
		});
	return (
		<PanelLinkRow
			icon={SparklesIcon}
			label={t("panel.details.abilities", "Abilities")}
			hint={hint}
			value={abilities.length > 0 ? abilities.length : undefined}
			onOpen={onOpen}
		/>
	);
}

/** "None" for nothing, the number otherwise; nothing while it loads. */
function useCountValue() {
	const { t } = useTranslation("bots");
	return (count: number | null | undefined) => {
		if (count === null || count === undefined) return undefined;
		return count === 0 ? t("panel.card.none", "None") : count;
	};
}

function ApprovalsRow({
	bot,
	onOpen,
}: Readonly<{ bot: IBot; onOpen: () => void }>) {
	const { t } = useTranslation("bots");
	const summary = useBotGrantSummary(bot.id);
	const countValue = useCountValue();
	return (
		<PanelLinkRow
			icon={ShieldCheckIcon}
			label={t("panel.grants.title", "Allowed actions")}
			value={countValue(summary?.standing)}
			onOpen={onOpen}
		/>
	);
}

function AskingRow({
	bot,
	onOpen,
}: Readonly<{ bot: IBot; onOpen: () => void }>) {
	const { t } = useTranslation("bots");
	const count = useBotAskingCount(bot.id);
	const countValue = useCountValue();
	return (
		<PanelLinkRow
			icon={UsersIcon}
			label={t("panel.card.asking", "Asking other bots")}
			value={countValue(count)}
			onOpen={onOpen}
		/>
	);
}

function ProjectsRow({
	bot,
	onOpen,
}: Readonly<{ bot: IBot; onOpen: () => void }>) {
	const { t } = useTranslation("bots");
	const apps = useBotApps(bot.id).data;
	if (!apps?.length) return null;
	return (
		<PanelLinkRow
			icon={FolderKanbanIcon}
			label={t("panel.card.projects", "In your projects")}
			value={apps.length}
			onOpen={onOpen}
		/>
	);
}

function TasksRow({
	bot,
	onOpen,
}: Readonly<{ bot: IBot; onOpen: () => void }>) {
	const { t } = useTranslation("bots");
	const count = useBotActiveTaskCount(bot.id);
	const countValue = useCountValue();
	return (
		<PanelLinkRow
			icon={AlarmClockIcon}
			label={t("panel.tasks.title", "Tasks")}
			value={countValue(count)}
			onOpen={onOpen}
		/>
	);
}

function EmailRow({
	bot,
	onOpen,
}: Readonly<{ bot: IBot; onOpen: () => void }>) {
	const { t } = useTranslation("bots");
	const address = useBotMailAddress(bot.id).data;
	if (address && !address.configured) return null;
	return (
		<PanelLinkRow
			icon={MailIcon}
			label={t("panel.mail.addressTitle", "Email address")}
			hint={address?.address ?? undefined}
			value={
				address && !address.address
					? t("panel.card.notSetUp", "Not set up")
					: undefined
			}
			onOpen={onOpen}
		/>
	);
}

function WebhooksRow({
	bot,
	onOpen,
}: Readonly<{ bot: IBot; onOpen: () => void }>) {
	const { t } = useTranslation("bots");
	const webhooks = useBotWebhooks(bot.id).data;
	const countValue = useCountValue();
	return (
		<PanelLinkRow
			icon={WebhookIcon}
			label={t("panel.webhooks.title", "Webhooks")}
			value={countValue(webhooks?.length)}
			onOpen={onOpen}
		/>
	);
}

function ChannelsRow({ onOpen }: Readonly<{ onOpen: () => void }>) {
	const { t } = useTranslation("bots");
	if (!useChannelsAvailable()) return null;
	return (
		<PanelLinkRow
			icon={MessagesSquareIcon}
			label={t("panel.channels.title", "Channels")}
			hint={t("panel.card.channelsHint", "Microsoft Teams, Discord")}
			onOpen={onOpen}
		/>
	);
}

function ExchangesRow({
	bot,
	onOpen,
}: Readonly<{ bot: IBot; onOpen: () => void }>) {
	const { t } = useTranslation("bots");
	const count = useBotExchangeCount(bot.id);
	const label = t("exchange.title", "Talked with");
	if (count === 0) {
		return (
			<PanelRow
				icon={WaypointsIcon}
				label={label}
				value={t("panel.card.noExchanges", "No bots yet")}
			/>
		);
	}
	return (
		<PanelLinkRow
			icon={WaypointsIcon}
			label={label}
			value={count ?? undefined}
			onOpen={onOpen}
		/>
	);
}

function UsageRow({ bot, name }: Readonly<{ bot: IBot; name: string }>) {
	const { t } = useTranslation("bots");
	const [open, setOpen] = useState(false);
	return (
		<>
			<PanelLinkRow
				icon={GaugeIcon}
				label={t("usage.action", "Usage & limits")}
				onOpen={() => setOpen(true)}
			/>
			<BotUsageDialog
				botId={bot.id}
				name={name}
				open={open}
				onOpenChange={setOpen}
			/>
		</>
	);
}

type OpenPage = (page: BotDetailPage) => void;

function SafetyGroup({
	bot,
	pages,
	onOpen,
}: Readonly<{
	bot: IBot;
	pages: readonly BotDetailPage[];
	onOpen: OpenPage;
}>) {
	const { t } = useTranslation("bots");
	return (
		<PanelGroup title={t("panel.card.safety", "Safety")}>
			<AutoApproveRow bot={bot} />
			<ApprovalsRow bot={bot} onOpen={() => onOpen("approvals")} />
			<AskingRow bot={bot} onOpen={() => onOpen("asking")} />
			<ProjectsRow bot={bot} onOpen={() => onOpen("projects")} />
			{pages.includes("encryption") && (
				<PanelLinkRow
					icon={LockIcon}
					label={t("panel.card.encryption", "Encrypted chats")}
					value={t("panel.encryption.on", "On")}
					onOpen={() => onOpen("encryption")}
				/>
			)}
		</PanelGroup>
	);
}

function ReachGroup({
	bot,
	pages,
	onOpen,
}: Readonly<{
	bot: IBot;
	pages: readonly BotDetailPage[];
	onOpen: OpenPage;
}>) {
	const { t } = useTranslation("bots");
	return (
		<PanelGroup title={t("panel.card.reach", "Reach")}>
			<BotNotifications bot={bot} />
			{pages.includes("tasks") && (
				<TasksRow bot={bot} onOpen={() => onOpen("tasks")} />
			)}
			{pages.includes("email") && (
				<EmailRow bot={bot} onOpen={() => onOpen("email")} />
			)}
			{pages.includes("webhooks") && (
				<WebhooksRow bot={bot} onOpen={() => onOpen("webhooks")} />
			)}
			{pages.includes("channels") && (
				<ChannelsRow onOpen={() => onOpen("channels")} />
			)}
		</PanelGroup>
	);
}

function ActivityGroup({
	bot,
	name,
	exchanges,
	onOpen,
}: Readonly<{
	bot: IBot;
	name: string;
	exchanges: boolean;
	onOpen: OpenPage;
}>) {
	const { t } = useTranslation("bots");
	if (!exchanges && bot.local) return null;
	return (
		<PanelGroup title={t("panel.card.activity", "Activity")}>
			{exchanges && (
				<ExchangesRow bot={bot} onOpen={() => onOpen("exchanges")} />
			)}
			{!bot.local && <UsageRow bot={bot} name={name} />}
		</PanelGroup>
	);
}

/**
 * The card under the bot's name: where it runs and what it thinks with, then what it may do,
 * how it reaches you and what it has done, one row per section with its current answer.
 */
export function BotDetails({
	view,
	actions,
	onOpen,
}: Readonly<{
	view: GlobalChatBotView;
	actions: BotPanelActions;
	onOpen: OpenPage;
}>) {
	const { t } = useTranslation("bots");
	const { bot } = view;
	const pages = botDetailPages(view);
	const ownBot = bot && bot.system !== "flux" ? bot : undefined;
	return (
		<div className="flex flex-col gap-6">
			<div className="flex flex-col gap-3 empty:hidden">
				{bot?.local && <LocalAccountNotice bot={bot} onMove={actions.onMove} />}
				{bot && <BotWorking bot={bot} />}
				{view.description && (
					<p className="px-1 text-[0.9375rem] leading-relaxed whitespace-pre-line text-muted-foreground">
						{view.description}
					</p>
				)}
			</div>
			<PanelGroup title={t("panel.card.status", "Status")}>
				{bot && !hasFixedLocation(bot.system) && <RunsOnRow bot={bot} />}
				<ModelRows view={view} />
				<AbilitiesRow view={view} onOpen={() => onOpen("abilities")} />
			</PanelGroup>
			{ownBot && <SafetyGroup bot={ownBot} pages={pages} onOpen={onOpen} />}
			{ownBot && <ReachGroup bot={ownBot} pages={pages} onOpen={onOpen} />}
			{bot && (
				<ActivityGroup
					bot={bot}
					name={view.name}
					exchanges={
						pages.includes("exchanges") && Boolean(actions.onOpenConversation)
					}
					onOpen={onOpen}
				/>
			)}
		</div>
	);
}

function useAbilityGroupLabels(): Record<BotCapabilityGroupId, string> {
	const { t } = useTranslation("bots");
	return useMemo(
		() => ({
			web: t("editor.abilities.groups.web"),
			apps: t("editor.abilities.groups.apps"),
			hands: t("editor.abilities.groups.hands"),
			talk: t("editor.abilities.groups.talk"),
			memory: t("editor.abilities.groups.memory"),
			security: t("editor.abilities.groups.security"),
		}),
		[t],
	);
}

function AbilityChip({ capability }: Readonly<{ capability: BotCapability }>) {
	const label = useBotCapabilityLabel();
	const Icon = BOT_CAPABILITY_ICONS[capability];
	return (
		<li className="inline-flex h-9 items-center gap-2 rounded-lg border bg-card px-3 text-sm">
			<Icon className="size-4 text-muted-foreground" aria-hidden />
			{label(capability)}
		</li>
	);
}

/** Its abilities sorted the way the editor groups them. */
function AbilitiesPage({
	view,
	actions,
}: Readonly<{ view: GlobalChatBotView; actions: BotPanelActions }>) {
	const { t } = useTranslation("bots");
	const groupLabels = useAbilityGroupLabels();
	const { abilities, flowPilot } = shownAbilities(view);
	const grouped = new Set<BotCapability>(
		BOT_CAPABILITY_GROUPS.flatMap((group) => group.capabilities),
	);
	const groups = [
		...BOT_CAPABILITY_GROUPS.map((group) => ({
			id: group.id,
			title: groupLabels[group.id],
			items: group.capabilities.filter((item) => abilities.includes(item)),
		})),
		{
			id: "other",
			title: "",
			items: abilities.filter((item) => !grouped.has(item)),
		},
	].filter((group) => group.items.length > 0);
	const { bot } = view;
	return (
		<>
			<PanelPageIntro>
				{abilities.length === 0
					? t("editor.preview.noCapabilities", "No abilities yet")
					: t("panel.card.abilitiesIntro", "What {{name}} can use.", {
							name: view.name,
						})}
			</PanelPageIntro>
			{groups.map((group) => (
				<section
					key={group.id}
					aria-label={group.title || undefined}
					className="flex flex-col gap-2"
				>
					{group.title && (
						<h3 className="px-1 text-[0.8125rem] font-semibold text-muted-foreground">
							{group.title}
						</h3>
					)}
					<ul className="flex flex-wrap gap-2">
						{group.items.map((capability) => (
							<AbilityChip key={capability} capability={capability} />
						))}
					</ul>
				</section>
			))}
			{flowPilot && (
				<p className="flex items-center gap-1.5 px-1 text-sm text-muted-foreground">
					<LockIcon className="size-3.5" aria-hidden />
					{t("editor.abilities.flowpilot.badge", "Always on")}
				</p>
			)}
			{bot && actions.onEdit && (
				<Button
					type="button"
					variant="outline"
					className="h-11 rounded-xl"
					onClick={() => actions.onEdit?.(bot)}
				>
					{t("panel.card.changeAbilities", "Change abilities")}
				</Button>
			)}
		</>
	);
}

function ProjectsPage({ bot, name }: Readonly<{ bot: IBot; name: string }>) {
	const { t } = useTranslation("bots");
	const apps = useBotApps(bot.id).data;
	if (apps && apps.length === 0) {
		return (
			<PanelPageIntro>
				{t(
					"panel.card.noProjects",
					"{{name}} doesn't work in any of your projects yet. Add projects in its settings.",
					{ name },
				)}
			</PanelPageIntro>
		);
	}
	return <BotAppAccess botId={bot.id} heading={false} />;
}

/** A section of the card on a page of its own. */
export function BotDetailPageContent({
	page,
	view,
	actions,
}: Readonly<{
	page: BotDetailPage;
	view: GlobalChatBotView;
	actions: BotPanelActions;
}>) {
	const { t } = useTranslation("bots");
	const { bot, name } = view;
	if (page === "abilities")
		return <AbilitiesPage view={view} actions={actions} />;
	if (!bot) return null;
	switch (page) {
		case "approvals":
			return (
				<>
					<PanelPageIntro>
						{t(
							"panel.card.approvalsIntro",
							"{{name}} asks you before it acts, except for what you allow here.",
							{ name },
						)}
					</PanelPageIntro>
					<BotToolGrants bot={bot} name={name} />
				</>
			);
		case "asking":
			return <BotPermissions bot={bot} name={name} />;
		case "projects":
			return <ProjectsPage bot={bot} name={name} />;
		case "encryption":
			return <BotEncryption bot={bot} />;
		case "tasks":
			return <BotTasks bot={bot} />;
		case "email":
			return <BotEmailAddress botId={bot.id} heading={false} />;
		case "webhooks":
			return <BotWebhooks key={bot.id} bot={bot} />;
		case "channels":
			return (
				<BotChannels
					key={bot.id}
					bot={bot}
					onOpenConversation={actions.onOpenConversation}
				/>
			);
		case "exchanges":
			return actions.onOpenConversation ? (
				<BotExchanges bot={bot} onOpen={actions.onOpenConversation} />
			) : null;
	}
}
