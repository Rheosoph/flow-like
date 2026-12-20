"use client";

import { useTranslation } from "@flow-like/locales";
import { BanIcon, BotIcon, EyeIcon, LaptopIcon, PlusIcon } from "lucide-react";
import { type ReactNode, useState } from "react";
import { Button } from "../ui/button";
import { BlockedPrincipalsDialog } from "./blocked-principals";

interface HeaderAction {
	key: string;
	label: string;
	icon: ReactNode;
	onSelect?: () => void;
}

function HeaderButton({
	action,
	primary = false,
}: Readonly<{ action: HeaderAction; primary?: boolean }>) {
	return (
		<Button
			type="button"
			variant={primary ? "default" : "outline"}
			size="icon"
			className={
				primary
					? "h-10 shrink-0 rounded-[10px] px-3 max-sm:w-10 sm:w-auto sm:gap-2"
					: "size-10 shrink-0 rounded-[10px]"
			}
			aria-label={action.label}
			title={action.label}
			onClick={action.onSelect}
		>
			{action.icon}
			{primary && <span className="hidden sm:inline">{action.label}</span>}
		</Button>
	);
}

/** The org chart's header: its title and the ways to add, move and show bots. */
export function BotsHeader({
	onNewBot,
	onMoveLocal,
	onManageVisibility,
	canManageBlocks = false,
}: Readonly<{
	onNewBot?: () => void;
	onMoveLocal?: () => void;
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
			key: "move",
			label: t("chats.moveLocal", "Move local bots"),
			icon: <LaptopIcon aria-hidden />,
			onSelect: onMoveLocal,
		},
	].filter((action) => action.onSelect);
	const create: HeaderAction = {
		key: "bot",
		label: t("crew.newBot", "New bot"),
		icon: <PlusIcon aria-hidden />,
		onSelect: onNewBot,
	};
	return (
		<header className="border-b px-4 py-3">
			<div className="flex items-center gap-3">
				<span className="inline-flex min-w-0 items-center gap-1.5 text-[13px] font-medium text-muted-foreground">
					<BotIcon className="size-3.75 shrink-0" aria-hidden />
					{t("chats.orgChart", "Org chart")}
				</span>
				<div className="ml-auto flex shrink-0 items-center gap-2">
					{tools.map((action) => (
						<HeaderButton key={action.key} action={action} />
					))}
					{create.onSelect && <HeaderButton action={create} primary />}
				</div>
			</div>
			{blocksOpen && <BlockedPrincipalsDialog onOpenChange={setBlocksOpen} />}
		</header>
	);
}
