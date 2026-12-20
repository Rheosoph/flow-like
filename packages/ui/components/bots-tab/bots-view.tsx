"use client";

import { useTranslation } from "@flow-like/locales";
import { useQueryClient } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import {
	type ReactNode,
	useCallback,
	useEffect,
	useMemo,
	useState,
} from "react";
import { useBackend } from "../../state/backend-state";
import type { IBot } from "../../state/backend-state/bot-state";
import { useGlobalChatStore } from "../../state/global-chat/global-chat-store";
import { ChatBotReactionProvider } from "../global-chat/chat-bot-reaction";
import { Button } from "../ui/button";
import { BotVisibilityDialog } from "./bot-visibility-dialog";
import { BotsHeader } from "./bots-header";
import { type CrewData, CrewDataScope } from "./crew-data";
import { useCrewMembers } from "./crew-grid";
import {
	dockRoute,
	dockSelectionForBot,
	legacyChatRoute,
} from "./dock-selection";
import { BotEditorDialog } from "./editor";
import { LocalBotsBanner, useLocalBotsBanner } from "./local-bots-banner";
import { MoveLocalBotsDialog } from "./move-local-bots-dialog";
import { OrgChartView } from "./org-chart";
import type { AppDestination } from "./org-chart/org-chart-context";
import { moveCheckKeys } from "./use-local-bot-moves";
import { useMoveRequest } from "./use-move-request";

const NO_BOTS: readonly IBot[] = [];

function CrewNotice({
	children,
	action,
}: Readonly<{ children: string; action?: ReactNode }>) {
	return (
		<div className="flex flex-wrap items-center gap-3 rounded-2xl border border-dashed px-4 py-3 text-sm text-muted-foreground">
			<span className="min-w-0 flex-1">{children}</span>
			{action}
		</div>
	);
}

const MOVE_CLOSED = { open: false, botId: null } as const;

/**
 * The review that moves bots from this computer to the account: opened by the banner, a bot's
 * chat (just that bot) or `?move=local` appearing in the URL, and only while signed in where
 * bots live locally. Closing drops the parameter.
 */
function useMoveReview(available: boolean) {
	const { requested, dismiss } = useMoveRequest();
	const [shown, setShown] = useState<{ open: boolean; botId: string | null }>(
		() => (requested ? { open: true, botId: null } : MOVE_CLOSED),
	);
	const [seenRequest, setSeenRequest] = useState(requested);
	if (requested !== seenRequest) {
		setSeenRequest(requested);
		if (requested) setShown({ open: true, botId: null });
	}
	const show = useCallback(
		(botId: string | null) => setShown({ open: true, botId }),
		[],
	);
	const close = useCallback(() => {
		setShown(MOVE_CLOSED);
		dismiss();
	}, [dismiss]);
	return {
		open: available && shown.open,
		botId: shown.botId,
		show,
		close,
	};
}

const stayOnOrgChart = () => {};

function OrgChartLayout(data: Readonly<CrewData>) {
	const { t } = useTranslation("bots");
	const queryClient = useQueryClient();
	const router = useRouter();
	const { me, mode, bots } = data;
	const signedIn = mode === "account";
	const hasCrew = mode !== "guest";
	const canMove = signedIn && Boolean(useBackend().botState?.local);
	const [editor, setEditor] = useState<{ open: boolean; botId: string | null }>(
		{ open: false, botId: null },
	);
	const [visibilityOpen, setVisibilityOpen] = useState(false);
	const allCrew = useCrewMembers(bots);
	const localBots = useMemo(
		() => bots?.filter((bot) => bot.local) ?? NO_BOTS,
		[bots],
	);
	const move = useMoveReview(canMove);
	const localBanner = useLocalBotsBanner(canMove ? me : null, localBots);
	const { show: showMove, close: closeMove } = move;

	const openChat = useCallback(
		(botId: string) => {
			const bot = bots?.find((item) => item.id === botId);
			router.push(
				dockRoute(
					bot ? dockSelectionForBot(bot, bots) : { type: "bot", botId },
				),
			);
		},
		[bots, router],
	);
	const openConversation = useCallback(
		(conversationId: string) =>
			router.push(dockRoute({ type: "conversation", conversationId })),
		[router],
	);
	const openApp = useCallback(
		(appId: string, where: AppDestination) => {
			const id = encodeURIComponent(appId);
			router.push(where === "app" ? `/use?id=${id}` : `/store?id=${id}`);
		},
		[router],
	);
	const openBot = useCallback(
		(bot: IBot) => router.push(dockRoute(dockSelectionForBot(bot, bots))),
		[bots, router],
	);
	const editBot = useCallback(
		(botId: string) => setEditor({ open: true, botId }),
		[],
	);
	const setEditorOpen = useCallback(
		(open: boolean) => {
			setEditor((current) => ({ ...current, open }));
			if (!open)
				void queryClient.invalidateQueries({ queryKey: moveCheckKeys.all });
		},
		[queryClient],
	);
	const openSaved = useCallback(
		(bot: IBot) => {
			if (!editor.botId) openBot(bot);
		},
		[editor.botId, openBot],
	);

	return (
		<>
			<div className="flex h-full min-h-0 w-full flex-1 flex-col">
				<BotsHeader
					canManageBlocks={signedIn}
					onNewBot={
						hasCrew && bots
							? () => setEditor({ open: true, botId: null })
							: undefined
					}
					onMoveLocal={
						canMove && localBots.length > 0 ? () => showMove(null) : undefined
					}
					onManageVisibility={
						hasCrew && bots ? () => setVisibilityOpen(true) : undefined
					}
				/>
				{localBanner.shown && (
					<div className="px-3 pt-3">
						<LocalBotsBanner
							count={localBots.length}
							onReview={() => showMove(null)}
							onDismiss={localBanner.hide}
						/>
					</div>
				)}
				{data.botsFailed && (
					<div className="px-3 pt-3">
						<CrewNotice
							action={
								<Button
									type="button"
									variant="outline"
									size="sm"
									onClick={data.retryBots}
								>
									{t("crew.retry", "Try again")}
								</Button>
							}
						>
							{t(
								"crew.loadFailedFlux",
								"Couldn't load your bots. Flux still works.",
							)}
						</CrewNotice>
					</div>
				)}
				<div className="flex min-h-0 flex-1 flex-col">
					<OrgChartView
						me={me}
						bots={bots}
						onOpenChat={openChat}
						onOpenConversation={openConversation}
						onOpenApp={openApp}
					/>
				</div>
			</div>
			<BotEditorDialog
				open={editor.open}
				onOpenChange={setEditorOpen}
				botId={editor.botId}
				onSaved={openSaved}
				onDuplicated={openBot}
			/>
			{hasCrew && visibilityOpen && (
				<BotVisibilityDialog
					members={allCrew}
					onOpenChange={setVisibilityOpen}
				/>
			)}
			{canMove && (
				<MoveLocalBotsDialog
					open={move.open}
					onOpenChange={(open) => {
						if (!open) closeMove();
					}}
					bots={localBots}
					botId={move.botId}
					onEditBot={editBot}
					onMoved={stayOnOrgChart}
				/>
			)}
		</>
	);
}

/** Old `/bots?conversation=` and `?bot=` links open the chat page instead. */
function useLegacyChatRedirect() {
	const router = useRouter();
	useEffect(() => {
		const route = legacyChatRoute(new URLSearchParams(window.location.search));
		if (route) router.replace(route);
	}, [router]);
}

/**
 * The org chart at `/bots`. Chats live in the sidebar and on the chat page. The global chat overlay
 * closes while it is open, so no chat shows twice.
 */
export function BotsView() {
	const closeOverlay = useGlobalChatStore((s) => s.closeOverlay);
	useLegacyChatRedirect();
	useEffect(() => {
		closeOverlay();
	}, [closeOverlay]);
	return (
		<ChatBotReactionProvider>
			<CrewDataScope>{(data) => <OrgChartLayout {...data} />}</CrewDataScope>
		</ChatBotReactionProvider>
	);
}
