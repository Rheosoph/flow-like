"use client";

import { usePathname } from "next/navigation";
import { useCallback } from "react";
import { useClientRouter } from "../../../lib/client-navigation";
import {
	PHONE_APPS_HREF,
	type PhoneHomeTab,
} from "../../home/chat-start/home-mode";
import { PhoneTabBar } from "../../home/chat-start/phone-tab-bar";
import { useHomeMode } from "../../home/chat-start/use-home-mode";
import { useSidebar } from "../../ui/sidebar";
import { PHONE_HOME_ROUTE, isPhoneTabRoute } from "./phone-tab-routes";

function ShellTabs({ pathname }: Readonly<{ pathname: string }>) {
	const router = useClientRouter();
	const { tab, setMode } = useHomeMode();
	const onHome = pathname === PHONE_HOME_ROUTE;
	const select = useCallback(
		(next: PhoneHomeTab) => {
			if (next === "apps") {
				router.push(PHONE_APPS_HREF);
				return;
			}
			setMode(next);
			if (!onHome) router.push(PHONE_HOME_ROUTE);
		},
		[router, setMode, onHome],
	);
	return <PhoneTabBar tab={onHome ? tab : "apps"} onSelect={select} />;
}

/**
 * The phone's Chat · Dashboard · Apps tabs under the page, on Home and My Apps only: a chat or
 * any deeper page gets the whole screen. Hosts render it after the page, inside the shell.
 */
export function PhoneTabs() {
	const { isMobile } = useSidebar();
	const pathname = usePathname();
	if (!isMobile || !isPhoneTabRoute(pathname)) return null;
	return <ShellTabs pathname={pathname ?? PHONE_HOME_ROUTE} />;
}
