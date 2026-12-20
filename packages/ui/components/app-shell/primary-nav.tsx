"use client";

import { useTranslation } from "@flow-like/locales";
import { Compass, LayoutGrid } from "lucide-react";
import { guideTargetForNav } from "../../lib/guide/guide-tours";
import { SidebarGroup, SidebarMenu } from "../ui/sidebar";
import { ShellNavItem } from "./shell-nav";

const LIBRARY_ROUTE = "/library";
const EXPLORE_ROUTE = "/store/explore";

/** My apps and Explore; chats live in the sidebar's list and the org chart behind a bot's panel. */
export function PrimaryNav() {
	const { t } = useTranslation(["nav", "common"]);
	return (
		<SidebarGroup className="py-1">
			<SidebarMenu className="gap-0.5">
				<ShellNavItem
					href={LIBRARY_ROUTE}
					label={t("nav:shell.myApps", "My apps")}
					icon={LayoutGrid}
					guide={guideTargetForNav(LIBRARY_ROUTE)}
				/>
				<ShellNavItem
					href={EXPLORE_ROUTE}
					label={t("common:explore", "Explore")}
					icon={Compass}
					guide={guideTargetForNav(EXPLORE_ROUTE)}
				/>
			</SidebarMenu>
		</SidebarGroup>
	);
}
