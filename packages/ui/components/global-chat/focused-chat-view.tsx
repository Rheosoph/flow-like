"use client";

import { useTranslation } from "@flow-like/locales";
import { UserRoundIcon } from "lucide-react";
import { usePathname, useSearchParams } from "next/navigation";
import {
	type ReactNode,
	useCallback,
	useEffect,
	useId,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useConversation } from "../../hooks/use-inbox";
import { useIsMobile } from "../../hooks/use-mobile";
import { useClientRouter } from "../../lib/client-navigation";
import { useBackend, useSignedIn } from "../../state/backend-state";
import type { IConversation } from "../../state/backend-state/inbox-state";
import {
	type ChatPageTarget,
	botChatRoute,
	botChatsOf,
	chatPageRoute,
	chatPageTargetOf,
	draftChatTarget,
	newChatRoute,
	nextBotChat,
	ownChatBots,
} from "../../state/global-chat/bot-chats";
import {
	botConversationId,
	isBotConversation,
} from "../../state/global-chat/global-chat-bots";
import {
	selectToolPromptHere,
	useGlobalChatStore,
} from "../../state/global-chat/global-chat-store";
import { forgetChatSession } from "../../state/global-chat/global-chat-stream";
import { PhoneChatHeader } from "../app-shell/mobile/phone-chat-header";
import { BotChatFrame, type BotPanelControl } from "../bots-tab/bot-chat-frame";
import type { BotPanelActions } from "../bots-tab/bot-details";
import { BotDirectCall } from "../bots-tab/bot-direct-call";
import { BotOverviewPanel } from "../bots-tab/bot-overview-panel";
import {
	DEFAULT_BOT_PANEL_TAB,
	botPanelTabs,
	shownBotPanelPage,
} from "../bots-tab/bot-panel-tabs";
import { useConversationMenu } from "../bots-tab/conversation-menu";
import { ConversationPanel } from "../bots-tab/conversation-panel";
import { type CrewData, CrewDataScope } from "../bots-tab/crew-data";
import {
	DockPanelLayoutProvider,
	dockPanelLayout,
	useDockPanelLayout,
} from "../bots-tab/crew-split-layout";
import {
	dockMoveRoute,
	dockPanelQuery,
	dockRoute,
	parseDockPanel,
} from "../bots-tab/dock-selection";
import { BotEditorDialog } from "../bots-tab/editor/bot-editor-dialog";
import { type MenuItems, OptionsDropdown } from "../bots-tab/row-menu";
import { SwipeBackLayer } from "../bots-tab/swipe-back-layer";
import { useBotChatRead } from "../bots-tab/use-bot-chat-read";
import { useDockChatSession } from "../bots-tab/use-dock-chat-session";
import { Button } from "../ui/button";
import { Skeleton } from "../ui/skeleton";
import { useDraftRelay } from "./chat-bot-avatar";
import { ChatBotReactionProvider } from "./chat-bot-reaction";
import {
	type FocusedBotTarget,
	type FocusedChatAddress,
	type FocusedChatTarget,
	type FocusedCrew,
	focusedChatConversation,
	focusedChatTarget,
} from "./focused-chat-model";
import { GlobalChatBody } from "./global-chat-body";
import { type GlobalChatBotView, useChatBotView } from "./use-global-chat-bot";

export type FocusedChatViewProps = FocusedChatAddress;

/**
 * Follows the global chat when it asks to be seen (a queued draft, an opened activity entry, a
 * tool waiting for the reader) by opening that chat here. A request from before the page mounted
 * is replayed only while its draft still waits to be sent.
 */
function useFollowRevealedChat(shown: ChatPageTarget) {
	const router = useClientRouter();
	const revealRequest = useGlobalChatStore((s) => s.revealRequest);
	const [draftAtMount] = useState(
		() => useGlobalChatStore.getState().draft !== null,
	);
	const seen = useRef<number | null>(draftAtMount ? null : revealRequest);
	useEffect(() => {
		if (seen.current === revealRequest) return;
		seen.current = revealRequest;
		const { draft, activeConversationId } = useGlobalChatStore.getState();
		const wanted = draft
			? draftChatTarget(draft)
			: chatPageTargetOf(activeConversationId);
		if (wanted.botId === shown.botId && wanted.chatId === shown.chatId) return;
		const fluxSession = isBotConversation(activeConversationId)
			? null
			: activeConversationId;
		router.replace(chatPageRoute(wanted, fluxSession));
	}, [revealRequest, router, shown.botId, shown.chatId]);
}

function FocusedMessage({
	title,
	body,
	action,
}: Readonly<{ title: string; body: string; action: ReactNode }>) {
	return (
		<div className="flex flex-1 flex-col items-center justify-center gap-3 px-6 text-center text-sm text-muted-foreground">
			<h2 className="text-base font-semibold text-foreground">{title}</h2>
			<p className="max-w-sm">{body}</p>
			{action}
		</div>
	);
}

function FocusedLoading() {
	return (
		<div className="flex flex-1 flex-col items-center justify-center gap-3 px-6">
			<Skeleton className="size-20 rounded-3xl" />
			<Skeleton className="h-5 w-40" />
			<Skeleton className="h-4 w-56" />
		</div>
	);
}

/** The chat's own options (pin, rename, delete) beside the bot's profile. */
function ConversationChatMenu({
	conversation,
	me,
	profile,
	onLeave,
}: Readonly<{
	conversation: IConversation;
	me: string | null;
	profile: MenuItems;
	onLeave: () => void;
}>) {
	const { items, dialogs } = useConversationMenu({
		conversation,
		me,
		onLeave,
	});
	const all: MenuItems = (kit) => (
		<>
			{items(kit)}
			<kit.Separator />
			{profile(kit)}
		</>
	);
	return (
		<>
			<OptionsDropdown items={all} />
			{dialogs}
		</>
	);
}

/**
 * The bot's panel on the chat page, mirrored into `?panel=` so a link opens it: closed when the
 * chat opens without one, and closed again when this chat's run asks for you while the panel
 * covers it.
 */
function useFocusedPanel(): BotPanelControl {
	const router = useClientRouter();
	const pathname = usePathname();
	const tab = parseDockPanel(useSearchParams());
	const layout = useDockPanelLayout();
	const asking = useGlobalChatStore(selectToolPromptHere);
	const onTabChange = useCallback(
		(next: BotPanelControl["tab"]) => {
			const query = dockPanelQuery(next, window.location.search);
			router.replace(
				`${pathname}${query ? `?${query}` : ""}${window.location.hash}`,
				{ scroll: false },
			);
		},
		[pathname, router],
	);
	const shown = useRef(tab);
	shown.current = tab;
	useEffect(() => {
		if (asking && layout === "sheet" && shown.current !== null)
			onTabChange(null);
	}, [asking, layout, onTabChange]);
	return useMemo(() => ({ tab, onTabChange }), [tab, onTabChange]);
}

/** Edit opens the editor over the chat; a copy continues on its own chat and a move on the org chart. */
function useFocusedPanelActions(
	edit: (botId: string) => void,
): BotPanelActions {
	const router = useClientRouter();
	const signedIn = useSignedIn();
	const backend = useBackend();
	const movable = signedIn && Boolean(backend.botState?.local);
	return useMemo(
		() => ({
			onEdit: (bot) => edit(bot.id),
			onDuplicated: (copy) =>
				router.push(dockRoute({ type: "bot", botId: copy.id })),
			onMove: movable ? () => router.push(dockMoveRoute()) : undefined,
			onOpenConversation: (conversationId) =>
				router.push(botChatRoute(conversationId)),
		}),
		[edit, movable, router],
	);
}

/** A further chat's title, at the top left while the bot's pill floats in the middle. */
function ChatTitle({ title }: Readonly<{ title: string }>) {
	return (
		<h1
			title={title}
			className="min-w-0 truncate px-2 text-sm leading-9 font-medium text-muted-foreground"
		>
			{title}
		</h1>
	);
}

/** The bot's panel over the phone's chat; back, or a swipe from its edge, returns to the chat. */
function PhoneBotPanel({
	view,
	panel,
	actions,
}: Readonly<{
	view: GlobalChatBotView;
	panel: BotPanelControl;
	actions: BotPanelActions;
}>) {
	const id = useId();
	const shown = shownBotPanelPage(panel.tab, view);
	if (!shown) return null;
	return (
		<SwipeBackLayer onBack={() => panel.onTabChange(null)}>
			{(back) => (
				<BotOverviewPanel
					id={id}
					view={view}
					layout="sheet"
					pages={{
						places: botPanelTabs(view),
						shown,
						onChange: panel.onTabChange,
					}}
					actions={actions}
					onClose={back}
				/>
			)}
		</SwipeBackLayer>
	);
}

function FocusedBotChat({
	target,
	conversation,
	me,
	onLeave,
}: Readonly<{
	target: FocusedBotTarget;
	conversation: IConversation | null;
	me: string | null;
	onLeave: () => void;
}>) {
	const { t } = useTranslation("bots");
	const { botId, chatId, selection } = target;
	const phone = useIsMobile();
	const draft = useDraftRelay();
	const view = useChatBotView(botId);
	const layout = useDockPanelLayout();
	const panel = useFocusedPanel();
	const [editing, setEditing] = useState<string | null>(null);
	const actions = useFocusedPanelActions(setEditing);
	useDockChatSession(botId, selection, chatId);
	useBotChatRead(
		botId,
		phone || panel.tab === null || layout === "column",
		chatId,
	);
	useFollowRevealedChat({ botId, chatId });
	const title = conversation?.title?.trim();
	const openProfile = () => {
		panel.onTabChange(DEFAULT_BOT_PANEL_TAB);
	};
	const profile: MenuItems = (kit) => (
		<kit.Item onSelect={openProfile}>
			<UserRoundIcon aria-hidden />
			{t("chats.openProfile", "Open {{name}}'s profile", { name: view.name })}
		</kit.Item>
	);
	const menu = conversation ? (
		<ConversationChatMenu
			conversation={conversation}
			me={me}
			profile={profile}
			onLeave={onLeave}
		/>
	) : (
		<OptionsDropdown items={profile} />
	);
	return (
		<>
			<BotDirectCall bot={botId ? view.bot : undefined} chatId={chatId}>
				{({ button, bar }) => {
					const body = (
						<GlobalChatBody
							variant="page"
							botId={botId}
							chatId={chatId}
							onDraftChange={draft.report}
							pillInset={!phone && !bar}
						/>
					);
					if (phone)
						return (
							<div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
								<PhoneChatHeader
									view={view}
									relay={draft.listener}
									panel={panel}
									actions={
										<>
											{button}
											{menu}
										</>
									}
								/>
								<div
									className="flex min-h-0 min-w-0 flex-1 flex-col"
									inert={panel.tab !== null || undefined}
								>
									{bar && <div className="shrink-0">{bar}</div>}
									{body}
								</div>
								<PhoneBotPanel view={view} panel={panel} actions={actions} />
							</div>
						);
					return (
						<BotChatFrame
							view={view}
							relay={draft.listener}
							panel={panel}
							actions={actions}
							start={title && <ChatTitle title={title} />}
							end={
								<>
									{button}
									{menu}
								</>
							}
						>
							{bar && <div className="shrink-0 pt-14">{bar}</div>}
							{body}
						</BotChatFrame>
					);
				}}
			</BotDirectCall>
			<BotEditorDialog
				open={editing !== null}
				onOpenChange={(open) => {
					if (!open) setEditing(null);
				}}
				botId={editing}
				onDuplicated={actions.onDuplicated}
			/>
		</>
	);
}

/** After the shown chat is deleted: the bot's newest other chat, else a new chat with it. */
function useLeaveFocusedChat(
	target: FocusedChatTarget,
	crew: FocusedCrew,
	conversation: IConversation | null,
) {
	const router = useClientRouter();
	const own = useMemo(
		() => ownChatBots(crew.bots, crew.me),
		[crew.bots, crew.me],
	);
	return useCallback(() => {
		if (target.kind !== "bot" || target.botId === null || !conversation) {
			router.replace(newChatRoute());
			return;
		}
		const { botId, chatId } = target;
		void forgetChatSession(botConversationId(botId, chatId));
		const next = nextBotChat(
			botChatsOf(crew.conversations, own),
			botId,
			conversation.id,
		);
		router.replace(
			next ? botChatRoute(next.conversationId) : newChatRoute(botId),
		);
	}, [conversation, crew.conversations, own, router, target]);
}

function FocusedChat({
	crew,
	conversationId,
	botId,
}: Readonly<FocusedChatViewProps & { crew: CrewData }>) {
	const { t } = useTranslation("bots");
	const router = useClientRouter();
	const fetched = useConversation(conversationId);
	const settled = fetched.isSuccess || fetched.isError;
	let loaded: IConversation | null | undefined = null;
	if (conversationId) loaded = settled ? (fetched.data ?? null) : undefined;
	const target = focusedChatTarget({ conversationId, botId }, loaded, crew);
	const conversation =
		target.kind === "bot"
			? focusedChatConversation(target, crew, loaded)
			: null;
	const leave = useLeaveFocusedChat(target, crew, conversation);
	const close = useCallback(() => router.push(newChatRoute()), [router]);

	switch (target.kind) {
		case "loading":
			return <FocusedLoading />;
		case "failed":
			return (
				<FocusedMessage
					title={t("chats.loadFailedTitle", "Couldn't load your bots")}
					body={t("chats.loadFailed", "Their chats open once the list loads.")}
					action={
						<Button
							type="button"
							variant="outline"
							size="sm"
							onClick={crew.retryBots}
						>
							{t("chats.retry", "Try again")}
						</Button>
					}
				/>
			);
		case "unavailable":
			return (
				<FocusedMessage
					title={t("chats.unavailableTitle", "Chat unavailable")}
					body={t(
						"chats.unavailable",
						"This chat isn't in your list anymore. It may have been deleted.",
					)}
					action={
						<Button type="button" variant="outline" size="sm" onClick={close}>
							{t("chats.newChat", "New chat")}
						</Button>
					}
				/>
			);
		case "conversation":
			return (
				<ConversationPanel
					conversationId={target.conversationId}
					me={crew.me}
					bots={crew.bots}
					onClose={close}
				/>
			);
		case "bot":
			return (
				<FocusedBotChat
					key={`${target.botId}:${target.chatId ?? ""}`}
					target={target}
					conversation={conversation}
					me={crew.me}
					onLeave={leave}
				/>
			);
	}
}

/** The bot's panel sits beside the chat while both fit, else it covers the chat as a sheet. */
function usePagePanelLayout(element: HTMLElement | null) {
	const [width, setWidth] = useState(0);
	useLayoutEffect(() => {
		if (!element) return;
		const measure = () => setWidth(element.getBoundingClientRect().width);
		measure();
		if (typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(measure);
		observer.observe(element);
		return () => observer.disconnect();
	}, [element]);
	return dockPanelLayout(width, 0);
}

/** One chat filling its container: the `/chat` page, with the chat list in the sidebar. */
export function FocusedChatView({
	conversationId,
	botId,
}: Readonly<FocusedChatViewProps>) {
	const closeOverlay = useGlobalChatStore((s) => s.closeOverlay);
	const [root, setRoot] = useState<HTMLDivElement | null>(null);
	const layout = usePagePanelLayout(root);
	useEffect(() => {
		closeOverlay();
	}, [closeOverlay]);
	return (
		<ChatBotReactionProvider>
			<DockPanelLayoutProvider value={layout}>
				<div
					ref={setRoot}
					className="@container/bots flex h-full min-h-0 w-full flex-1 flex-col overflow-clip bg-background"
				>
					<CrewDataScope>
						{(crew) => (
							<FocusedChat
								crew={crew}
								conversationId={conversationId}
								botId={botId}
							/>
						)}
					</CrewDataScope>
				</div>
			</DockPanelLayoutProvider>
		</ChatBotReactionProvider>
	);
}
