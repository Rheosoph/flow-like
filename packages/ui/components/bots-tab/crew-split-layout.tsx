"use client";

import { createContext, useContext } from "react";

export const MIN_CHAT_WIDTH = 360;
const MIN_DIRECTORY_WIDTH = 280;
export const BOT_PANEL_WIDTH = 400;

/** Beside the chat, or over it as a full-height sheet. */
export type DockPanelLayout = "column" | "sheet";

const DockPanelLayoutContext = createContext<DockPanelLayout>("sheet");

/** Lets the chat page put the bot's panel beside the chat when both fit. */
export const DockPanelLayoutProvider = DockPanelLayoutContext.Provider;

/** A column while the chat and the panel fit side by side; a sheet otherwise. */
export function dockPanelLayout(
	containerWidth: number,
	directoryWidth = MIN_DIRECTORY_WIDTH,
): DockPanelLayout {
	return containerWidth >= directoryWidth + MIN_CHAT_WIDTH + BOT_PANEL_WIDTH
		? "column"
		: "sheet";
}

export function useDockPanelLayout(): DockPanelLayout {
	return useContext(DockPanelLayoutContext);
}

const DockCompactContext = createContext(false);

/** The conversation fills the view (a phone, or a window too narrow for anything beside it). */
export function useDockCompact(): boolean {
	return useContext(DockCompactContext);
}
