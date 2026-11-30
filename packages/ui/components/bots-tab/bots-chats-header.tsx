"use client";

import { useTranslation } from "@flow-like/locales";
import {
	BanIcon,
	BotIcon,
	EllipsisIcon,
	EyeIcon,
	MessageSquarePlusIcon,
	PlusIcon,
	SearchIcon,
	StarIcon,
	UsersIcon,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import { cn } from "../../lib/utils";
import { Button } from "../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { BlockedPrincipalsDialog } from "./blocked-principals";
import type { BotsView } from "./dock-selection";

interface HeaderAction {
	key: string;
	label: string;
	icon: ReactNode;
	onSelect?: () => void;
	labeled?: boolean;
}

function ViewSwitch({
	view,
	onChange,
}: Readonly<{ view: BotsView; onChange: (view: BotsView) => void }>) {
	const { t } = useTranslation("bots");
	const options: { value: BotsView; label: string }[] = [
		{ value: "chats", label: t("teams.chats.view.chats", "Chats") },
		{ value: "org", label: t("teams.chats.view.org", "Org chart") },
	];
	return (
		<fieldset className="m-0 inline-flex h-10 min-w-0 shrink-0 items-stretch rounded-[10px] border bg-card p-0.5">
			<legend className="sr-only">
				{t("teams.chats.view.label", "Bots view")}
			</legend>
			{options.map((option) => (
				<button
					key={option.value}
					type="button"
					aria-pressed={view === option.value}
					onClick={() => onChange(option.value)}
					className={cn(
						"rounded-[8px] px-3 text-sm font-medium outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring",
						view === option.value
							? "bg-primary text-primary-foreground"
							: "text-muted-foreground hover:text-foreground",
					)}
				>
					{option.label}
				</button>
			))}
		</fieldset>
	);
}

function IconAction({
	action,
	primary = false,
}: Readonly<{ action: HeaderAction; primary?: boolean }>) {
	return (
		<Button
			type="button"
			variant={primary ? "default" : "outline"}
			size="icon"
			className={cn(
				"size-10 shrink-0 rounded-[10px]",
				action.labeled &&
					"@min-[1180px]/bots-header:w-auto @min-[1180px]/bots-header:px-3",
			)}
			aria-label={action.label}
			title={action.label}
			disabled={!action.onSelect}
			onClick={action.onSelect}
		>
			{action.icon}
			{action.labeled && (
				<span className="hidden @min-[1180px]/bots-header:inline">
					{action.label}
				</span>
			)}
		</Button>
	);
}

function ActionMenu({
	label,
	icon,
	actions,
	primary = false,
}: Readonly<{
	label: string;
	icon: ReactNode;
	actions: readonly HeaderAction[];
	primary?: boolean;
}>) {
	return (
		<DropdownMenu>
			<DropdownMenuTrigger asChild>
				<Button
					type="button"
					variant={primary ? "default" : "outline"}
					size="icon"
					className="size-10 shrink-0 rounded-[10px]"
					aria-label={label}
					title={label}
					disabled={actions.every((action) => !action.onSelect)}
				>
					{icon}
				</Button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align="end" className="min-w-52">
				{actions.map((action) => (
					<DropdownMenuItem
						key={action.key}
						disabled={!action.onSelect}
						onSelect={action.onSelect}
						className="py-2.5"
					>
						{action.icon}
						{action.label}
					</DropdownMenuItem>
				))}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

/**
 * Bots tab header: the Chats / Org chart switch, search and the ways to start something.
 * Below 820 px of header width the secondary actions and the create actions fold into two menus,
 * and below 560 px the search takes its own row.
 */
export function BotsChatsHeader({
	view,
	onViewChange,
	showViewSwitch,
	search,
	onSearchChange,
	onNewBot,
	onNewRoom,
	onNewMessage,
	onShowStarred,
	onManageVisibility,
	canManageBlocks = false,
}: Readonly<{
	view: BotsView;
	onViewChange: (view: BotsView) => void;
	showViewSwitch: boolean;
	search: string;
	onSearchChange: (value: string) => void;
	onNewBot?: () => void;
	onNewRoom?: () => void;
	onNewMessage?: () => void;
	onShowStarred?: () => void;
	onManageVisibility?: () => void;
	canManageBlocks?: boolean;
}>) {
	const { t } = useTranslation("bots");
	const [blocksOpen, setBlocksOpen] = useState(false);

	const tools: HeaderAction[] = [
		{
			key: "blocks",
			label: t("crew.blocks.title", "Blocked users and bots"),
			icon: <BanIcon aria-hidden />,
			onSelect: canManageBlocks ? () => setBlocksOpen(true) : undefined,
		},
		{
			key: "visibility",
			label: t("crew.visibility.title", "Bots in this profile"),
			icon: <EyeIcon aria-hidden />,
			onSelect: onManageVisibility,
		},
		{
			key: "starred",
			label: t("crew.marks.starredShort", "Starred"),
			icon: <StarIcon aria-hidden />,
			onSelect: onShowStarred,
			labeled: true,
		},
	].filter((action) => action.onSelect);

	const creates: HeaderAction[] = [
		{
			key: "message",
			label: t("crew.newMessage", "New message"),
			icon: <MessageSquarePlusIcon aria-hidden />,
			onSelect: onNewMessage,
			labeled: true,
		},
		{
			key: "room",
			label: t("crew.newRoom", "New room"),
			icon: <UsersIcon aria-hidden />,
			onSelect: onNewRoom,
			labeled: true,
		},
		{
			key: "bot",
			label: t("crew.newBot", "New bot"),
			icon: <PlusIcon aria-hidden />,
			onSelect: onNewBot,
			labeled: true,
		},
	];

	return (
		<header className="@container/bots-header border-b px-4 py-3">
			<div className="flex flex-wrap items-center gap-x-3 gap-y-2.5 @min-[820px]/bots-header:gap-x-4">
				<div className="flex min-w-0 items-center gap-3">
					<span
						className={cn(
							"inline-flex shrink-0 items-center gap-1.5 text-[13px] font-medium text-muted-foreground",
							showViewSwitch && "@max-[820px]/bots-header:hidden",
						)}
					>
						<BotIcon className="size-3.75" aria-hidden />
						{t("crew.eyebrow", "Bots")}
					</span>
					{showViewSwitch && <ViewSwitch view={view} onChange={onViewChange} />}
				</div>
				{view === "chats" && (
					<label
						className={cn(
							"flex h-10 min-w-0 flex-1 basis-40 items-center gap-2 rounded-[10px] border bg-card px-3 text-muted-foreground focus-within:border-primary @min-[820px]/bots-header:ml-auto @min-[820px]/bots-header:max-w-[270px]",
							showViewSwitch &&
								"@max-[560px]/bots-header:order-last @max-[560px]/bots-header:basis-full",
						)}
					>
						<SearchIcon className="size-4 shrink-0" aria-hidden />
						<input
							type="search"
							value={search}
							onChange={(event) => onSearchChange(event.target.value)}
							aria-label={t(
								"crew.search.label",
								"Search bots, people and chats",
							)}
							placeholder={t(
								"crew.search.placeholder",
								"Search bots, people, chats",
							)}
							className="h-9 min-w-0 flex-1 appearance-none bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground"
						/>
					</label>
				)}
				<div
					className={cn(
						"flex shrink-0 items-center gap-2 @max-[820px]/bots-header:hidden",
						view !== "chats" && "ml-auto",
					)}
				>
					{[...tools, ...creates].map((action) => (
						<IconAction
							key={action.key}
							action={action}
							primary={action.key === "bot"}
						/>
					))}
				</div>
				<div className="ml-auto hidden shrink-0 items-center gap-2 @max-[820px]/bots-header:flex">
					{tools.length > 0 && (
						<ActionMenu
							label={t("crew.header.more", "More")}
							icon={<EllipsisIcon aria-hidden />}
							actions={[...tools].reverse()}
						/>
					)}
					<ActionMenu
						primary
						label={t("crew.header.create", "Create")}
						icon={<PlusIcon aria-hidden />}
						actions={creates}
					/>
				</div>
			</div>
			{blocksOpen && <BlockedPrincipalsDialog onOpenChange={setBlocksOpen} />}
		</header>
	);
}
