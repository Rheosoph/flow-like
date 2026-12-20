"use client";

import type { ReactElement } from "react";
import { CONTEXT_KIT, type MenuItems } from "../bots-tab/row-menu";
import {
	ContextMenu,
	ContextMenuContent,
	ContextMenuTrigger,
} from "../ui/context-menu";

/**
 * Right-click on a sidebar row opens `items`. In the collapsed rail this is the only way to act on
 * a row, since its ⋯ and hover buttons are hidden there. Not modal, so an item can open a dialog.
 */
export function SidebarRowMenu({
	items,
	onOpenChange,
	children,
}: Readonly<{
	items: MenuItems;
	onOpenChange?: (open: boolean) => void;
	children: ReactElement;
}>) {
	return (
		<ContextMenu modal={false} onOpenChange={onOpenChange}>
			<ContextMenuTrigger asChild>{children}</ContextMenuTrigger>
			<ContextMenuContent className="w-60">
				{items(CONTEXT_KIT)}
			</ContextMenuContent>
		</ContextMenu>
	);
}
