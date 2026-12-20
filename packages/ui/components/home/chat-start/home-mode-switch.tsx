"use client";

import { useTranslation } from "@flow-like/locales";
import { Tabs, TabsList, TabsTrigger } from "../../ui/tabs";
import { type HomeMode, parseHomeMode } from "./home-mode";

/** Chat / Dashboard, top right on Home. */
export function HomeModeSwitch({
	mode,
	onModeChange,
}: Readonly<{ mode: HomeMode; onModeChange: (mode: HomeMode) => void }>) {
	const { t } = useTranslation("chat");
	return (
		<Tabs
			value={mode}
			onValueChange={(value) => {
				const next = parseHomeMode(value);
				if (next) onModeChange(next);
			}}
		>
			<TabsList aria-label={t("start.modeSwitch", "Start page")}>
				<TabsTrigger value="chat" className="px-3">
					{t("start.chat", "Chat")}
				</TabsTrigger>
				<TabsTrigger value="dashboard" className="px-3">
					{t("start.dashboard", "Dashboard")}
				</TabsTrigger>
			</TabsList>
		</Tabs>
	);
}
