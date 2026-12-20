"use client";

import type { ReactNode } from "react";
import {
	Sidebar,
	SidebarContent,
	SidebarFooter,
	SidebarHeader,
	SidebarMenu,
	SidebarMenuItem,
	SidebarRail,
	useSidebar,
} from "../ui/sidebar";
import { BuildNav } from "./builder-tools";
import { ShellChatList } from "./chat-list";
import { GuideRow } from "./guide-row";
import { PhoneDrawer } from "./mobile/phone-drawer";
import { PrimaryNav } from "./primary-nav";
import { RailChats } from "./rail-chats";
import { NewChatButton, ShellHeader } from "./shell-header";

export interface ShellSidebarProps {
	/** The workspace switcher; `WorkspaceSwitcherTrigger` draws its button. */
	switcher: ReactNode;
	/** The Pinned group: the host's shortcuts with `usePinnedSection()` in front. */
	pinned: ReactNode;
	/** The account chip that opens the account menu. */
	account: ReactNode;
	signedIn: boolean;
	/** Creates a coding project for the Build menu's Create flow. */
	onCreateProject?: (projectName: string, isOnline: boolean) => Promise<void>;
}

/**
 * The app sidebar: workspace and New chat on top, then pinned bots, apps and pages, the main
 * places, Build while Builder tools are on, and every chat: own bots, team bots, people and
 * groups, with Needs you on top. Collapsed to the rail, the chats sit behind one Chats button
 * under New chat. The guide and the account sit at
 * the bottom.
 */
export function ShellSidebar({
	switcher,
	pinned,
	account,
	signedIn,
	onCreateProject,
}: Readonly<ShellSidebarProps>) {
	const { isMobile } = useSidebar();
	if (isMobile)
		return (
			<Sidebar collapsible="icon" side="left">
				<PhoneDrawer
					switcher={switcher}
					pinned={pinned}
					account={account}
					signedIn={signedIn}
					onCreateProject={onCreateProject}
				/>
			</Sidebar>
		);
	return (
		<Sidebar collapsible="icon" side="left">
			<SidebarHeader className="gap-1.5 px-2 pt-2 pb-1">
				<ShellHeader switcher={switcher} />
				<NewChatButton />
				<RailChats />
			</SidebarHeader>
			<SidebarContent className="gap-0">
				{pinned}
				<PrimaryNav />
				<BuildNav onCreateProject={onCreateProject} signedIn={signedIn} />
				<ShellChatList />
			</SidebarContent>
			<SidebarFooter className="gap-1.5">
				<GuideRow />
				<SidebarMenu>
					<SidebarMenuItem>{account}</SidebarMenuItem>
				</SidebarMenu>
			</SidebarFooter>
			<SidebarRail />
		</Sidebar>
	);
}
