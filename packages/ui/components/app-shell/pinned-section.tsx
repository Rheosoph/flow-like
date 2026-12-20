"use client";

import { useTranslation } from "@flow-like/locales";
import { Pin, PinOff, SquarePen } from "lucide-react";
import { usePathname, useSearchParams } from "next/navigation";
import { type ReactNode, useCallback, useMemo } from "react";
import { toast } from "sonner";
import { useInvoke } from "../../hooks/use-invoke";
import {
	usePinnedApps,
	usePinnedBots,
	useSetAppPinned,
	useSetBotPinned,
} from "../../hooks/use-pins";
import { useClientRouter } from "../../lib/client-navigation";
import { useBackend } from "../../state/backend-state";
import {
	CHAT_ROUTE,
	newChatRoute,
	useBotChats,
} from "../../state/global-chat/bot-chats";
import type { MenuItems, MenuKit } from "../bots-tab/row-menu";
import type { BotAppearance } from "../bots/types";
import { Avatar, AvatarFallback, AvatarImage } from "../ui/avatar";
import {
	SidebarMenuAction,
	SidebarMenuButton,
	SidebarMenuItem,
} from "../ui/sidebar";
import { ShellBotFace } from "./shell-bot-face";
import { ShellLink } from "./shell-link";
import { SidebarRowMenu } from "./sidebar-row-menu";
import {
	botOpenRoute,
	isSystemBotKey,
	newestChatByBot,
	pinKeyBotId,
	useShellBots,
} from "./use-shell-bots";

interface IPinnedBotRow {
	key: string;
	botId: string | undefined;
	name: string;
	appearance: Partial<BotAppearance>;
	href: string;
}

interface IPinnedAppRow {
	appId: string;
	name: string;
	icon?: string;
}

/** What the sidebar's Pinned group shows above the page shortcuts. */
export interface PinnedSectionSlot {
	label: string;
	leading: ReactNode;
	leadingCount: number;
	emptyHint: ReactNode;
}

function usePinnedBotRows(): IPinnedBotRow[] {
	const pinned = usePinnedBots();
	const { describe } = useShellBots();
	const { chats } = useBotChats();
	return useMemo(() => {
		const newest = newestChatByBot(chats);
		return pinned.keys.flatMap((key) => {
			const view = describe(pinKeyBotId(key));
			if (!view.bot && !isSystemBotKey(key)) return [];
			const botId = view.bot?.id;
			return [
				{
					key,
					botId,
					name: view.name,
					appearance: view.appearance,
					href: botOpenRoute(key, botId ? newest.get(botId) : undefined),
				},
			];
		});
	}, [pinned.keys, describe, chats]);
}

function usePinnedAppRows(): IPinnedAppRow[] {
	const pinned = usePinnedApps();
	const backend = useBackend();
	const apps = useInvoke(backend.appState.getApps, backend.appState, []);
	return useMemo(() => {
		const metadata = new Map(
			(apps.data ?? []).map(([app, meta]) => [app.id, meta]),
		);
		return pinned.appIds.flatMap((appId) => {
			if (!metadata.has(appId)) return [];
			const meta = metadata.get(appId);
			return [
				{ appId, name: meta?.name ?? appId, icon: meta?.icon ?? undefined },
			];
		});
	}, [pinned.appIds, apps.data]);
}

/** Rail rows hold a 20 px face; centred with a smaller inset so it does not sit off to the right. */
const PINNED_BUTTON =
	"group-data-[collapsible=icon]:justify-center group-data-[collapsible=icon]:p-1!";
const PINNED_LABEL = "truncate group-data-[collapsible=icon]:hidden";

/** Unpins and reports a failure as a toast. */
function useUnpin(name: string, unpin: () => Promise<unknown>) {
	const { t } = useTranslation("nav");
	return useCallback(() => {
		unpin().catch((error: unknown) =>
			toast.error(
				t("shell.unpinFailed", "Could not unpin {{name}}: {{error}}", {
					name,
					error: error instanceof Error ? error.message : String(error),
				}),
			),
		);
	}, [name, unpin, t]);
}

function UnpinAction({
	name,
	onUnpin,
}: Readonly<{ name: string; onUnpin: () => void }>) {
	const { t } = useTranslation("nav");
	const label = t("shell.unpin", "Unpin {{name}}", { name });
	return (
		<SidebarMenuAction
			showOnHover
			aria-label={label}
			title={label}
			onClick={onUnpin}
			className="text-primary hover:text-primary"
		>
			<Pin className="fill-current" />
		</SidebarMenuAction>
	);
}

function UnpinItem({
	kit,
	name,
	onUnpin,
}: Readonly<{ kit: MenuKit; name: string; onUnpin: () => void }>) {
	const { t } = useTranslation("nav");
	return (
		<kit.Item onSelect={onUnpin}>
			<PinOff />
			{t("shell.unpin", "Unpin {{name}}", { name })}
		</kit.Item>
	);
}

function PinnedBotItem({
	row,
	active,
}: Readonly<{ row: IPinnedBotRow; active: boolean }>) {
	const { t } = useTranslation("nav");
	const router = useClientRouter();
	const setPinned = useSetBotPinned();
	const unpin = useCallback(
		() => setPinned.mutateAsync({ key: row.key, pinned: false }),
		[setPinned, row.key],
	);
	const onUnpin = useUnpin(row.name, unpin);
	const { botId } = row;
	const items: MenuItems = (kit) => (
		<>
			{botId && (
				<kit.Item onSelect={() => router.push(newChatRoute(botId))}>
					<SquarePen />
					{t("shell.newChatWith", "New chat with {{bot}}", { bot: row.name })}
				</kit.Item>
			)}
			<UnpinItem kit={kit} name={row.name} onUnpin={onUnpin} />
		</>
	);
	return (
		<SidebarMenuItem>
			<SidebarRowMenu items={items}>
				<SidebarMenuButton
					asChild
					isActive={active}
					tooltip={row.name}
					className={PINNED_BUTTON}
				>
					<ShellLink href={row.href} aria-current={active ? "page" : undefined}>
						<span className="flex size-5 shrink-0 items-center justify-center overflow-hidden rounded-full bg-muted">
							<ShellBotFace appearance={row.appearance} size={20} />
						</span>
						<span className={PINNED_LABEL}>{row.name}</span>
					</ShellLink>
				</SidebarMenuButton>
			</SidebarRowMenu>
			<UnpinAction name={row.name} onUnpin={onUnpin} />
		</SidebarMenuItem>
	);
}

function PinnedAppItem({
	row,
	active,
}: Readonly<{ row: IPinnedAppRow; active: boolean }>) {
	const setPinned = useSetAppPinned();
	const unpin = useCallback(
		() => setPinned.mutateAsync({ appId: row.appId, pinned: false }),
		[setPinned, row.appId],
	);
	const onUnpin = useUnpin(row.name, unpin);
	const items: MenuItems = (kit) => (
		<UnpinItem kit={kit} name={row.name} onUnpin={onUnpin} />
	);
	return (
		<SidebarMenuItem>
			<SidebarRowMenu items={items}>
				<SidebarMenuButton
					asChild
					isActive={active}
					tooltip={row.name}
					className={PINNED_BUTTON}
				>
					<ShellLink
						href={`/use?${new URLSearchParams({ id: row.appId })}`}
						aria-current={active ? "page" : undefined}
					>
						<Avatar className="size-5 shrink-0 rounded-md border border-sidebar-border/70">
							<AvatarImage
								src={row.icon ?? "/app-logo.webp"}
								alt=""
								className="rounded-md object-cover"
							/>
							<AvatarFallback className="rounded-md text-[9px]">
								{row.name.substring(0, 2).toUpperCase()}
							</AvatarFallback>
						</Avatar>
						<span className={PINNED_LABEL}>{row.name}</span>
					</ShellLink>
				</SidebarMenuButton>
			</SidebarRowMenu>
			<UnpinAction name={row.name} onUnpin={onUnpin} />
		</SidebarMenuItem>
	);
}

function PinnedRows({
	bots,
	apps,
}: Readonly<{ bots: IPinnedBotRow[]; apps: IPinnedAppRow[] }>) {
	const pathname = usePathname();
	const params = useSearchParams();
	const openBot = pathname === CHAT_ROUTE ? params.get("bot") : null;
	const openApp = pathname === "/use" ? params.get("id") : null;
	return (
		<>
			{bots.map((row) => (
				<PinnedBotItem
					key={row.key}
					row={row}
					active={
						openBot !== null && (openBot === row.key || openBot === row.botId)
					}
				/>
			))}
			{apps.map((row) => (
				<PinnedAppItem
					key={row.appId}
					row={row}
					active={openApp === row.appId}
				/>
			))}
		</>
	);
}

/**
 * Pinned bots, then pinned apps, for the Pinned group; the host's page shortcuts follow them in
 * the same group.
 */
export function usePinnedSection(): PinnedSectionSlot {
	const { t } = useTranslation("nav");
	const bots = usePinnedBotRows();
	const apps = usePinnedAppRows();
	return {
		label: t("shell.pinned", "Pinned"),
		leading: <PinnedRows bots={bots} apps={apps} />,
		leadingCount: bots.length + apps.length,
		emptyHint: (
			<p className="px-2 pt-0.5 pb-1.5 text-xs leading-relaxed text-sidebar-foreground/60 group-data-[collapsible=icon]:hidden">
				{t(
					"shell.pinnedEmpty",
					"Pin a bot from a chat's ⋯ menu, or an app from its card.",
				)}
			</p>
		),
	};
}
