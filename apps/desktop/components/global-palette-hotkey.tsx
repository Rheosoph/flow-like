"use client";

import {
	type SpotlightItem,
	useSpotlightStore,
} from "@flow-like/flow-like-ui/state/spotlight-state";
import { useTranslation } from "@flow-like/locales";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { register, unregister } from "@tauri-apps/plugin-global-shortcut";
import { Keyboard } from "lucide-react";
import { useCallback, useEffect, useMemo } from "react";
import { toast } from "sonner";
import { create } from "zustand";
import {
	desktopPlatform,
	isMobileDevice,
	isTauriRuntime,
} from "../lib/platform";

const STORAGE_KEY = "palette:global-hotkey";
const MAIN_WINDOW_LABEL = "main";

export interface GlobalPaletteHotkeyPreference {
	enabled: boolean;
	accelerator: string;
}

const DEFAULT_PREFERENCE: GlobalPaletteHotkeyPreference = {
	enabled: false,
	accelerator: "CommandOrControl+Shift+Space",
};

function readPreference(): GlobalPaletteHotkeyPreference {
	if (typeof window === "undefined") return DEFAULT_PREFERENCE;
	try {
		const parsed = JSON.parse(window.localStorage.getItem(STORAGE_KEY) ?? "{}");
		return {
			enabled: parsed?.enabled === true,
			accelerator:
				typeof parsed?.accelerator === "string" && parsed.accelerator
					? parsed.accelerator
					: DEFAULT_PREFERENCE.accelerator,
		};
	} catch {
		return DEFAULT_PREFERENCE;
	}
}

interface GlobalPaletteHotkeyStore extends GlobalPaletteHotkeyPreference {
	setEnabled: (enabled: boolean) => void;
	setAccelerator: (accelerator: string) => void;
}

function persist(preference: GlobalPaletteHotkeyPreference) {
	try {
		window.localStorage.setItem(STORAGE_KEY, JSON.stringify(preference));
	} catch {
		// storage unavailable: the preference lasts for this session only
	}
}

export const useGlobalPaletteHotkeyStore = create<GlobalPaletteHotkeyStore>(
	(set, get) => ({
		...readPreference(),
		setEnabled: (enabled) => {
			set({ enabled });
			persist({ enabled, accelerator: get().accelerator });
		},
		setAccelerator: (accelerator) => {
			set({ accelerator });
			persist({ enabled: get().enabled, accelerator });
		},
	}),
);

export function formatAccelerator(accelerator: string): string {
	const mac = desktopPlatform() === "macos";
	const parts = accelerator.split("+").map((part) => {
		switch (part) {
			case "CommandOrControl":
			case "CmdOrCtrl":
				return mac ? "⌘" : "Ctrl";
			case "Command":
			case "Cmd":
			case "Super":
				return mac ? "⌘" : "Win";
			case "Control":
			case "Ctrl":
				return mac ? "⌃" : "Ctrl";
			case "Shift":
				return mac ? "⇧" : "Shift";
			case "Alt":
			case "Option":
				return mac ? "⌥" : "Alt";
			default:
				return part;
		}
	});
	return mac ? parts.join("") : parts.join("+");
}

function isDesktopRuntime(): boolean {
	return isTauriRuntime() && !isMobileDevice();
}

async function revealWindowAndOpenPalette() {
	const window = getCurrentWebviewWindow();
	await window.unminimize();
	await window.show();
	await window.setFocus();
	useSpotlightStore.getState().open();
}

export function GlobalPaletteHotkey() {
	const { t } = useTranslation();
	const enabled = useGlobalPaletteHotkeyStore((state) => state.enabled);
	const accelerator = useGlobalPaletteHotkeyStore((state) => state.accelerator);

	useEffect(() => {
		if (!enabled || !isDesktopRuntime()) return;
		if (getCurrentWebviewWindow().label !== MAIN_WINDOW_LABEL) return;

		let cancelled = false;
		let registered = false;

		register(accelerator, (event) => {
			if (event.state !== "Pressed") return;
			void revealWindowAndOpenPalette();
		})
			.then(() => {
				registered = true;
				if (cancelled) void unregister(accelerator).catch(() => {});
			})
			.catch(() => {
				if (cancelled) return;
				toast.error(
					t(
						"palette.hotkey.registerFailed",
						"Could not register {{keys}}. Another app may already be using this shortcut.",
						{ keys: formatAccelerator(accelerator) },
					),
				);
				useGlobalPaletteHotkeyStore.getState().setEnabled(false);
			});

		return () => {
			cancelled = true;
			if (registered) void unregister(accelerator).catch(() => {});
		};
	}, [enabled, accelerator, t]);

	return null;
}

export function useGlobalPaletteHotkeyItems(): SpotlightItem[] {
	const { t } = useTranslation();
	const enabled = useGlobalPaletteHotkeyStore((state) => state.enabled);
	const accelerator = useGlobalPaletteHotkeyStore((state) => state.accelerator);
	const setEnabled = useGlobalPaletteHotkeyStore((state) => state.setEnabled);
	const desktop = isDesktopRuntime();

	const toggle = useCallback(() => {
		const next = !enabled;
		setEnabled(next);
		if (next) {
			toast.success(
				t(
					"palette.hotkey.enabled",
					"System-wide shortcut turned on: press {{keys}} anywhere to open the command palette",
					{ keys: formatAccelerator(accelerator) },
				),
			);
		}
	}, [enabled, accelerator, setEnabled, t]);

	return useMemo(() => {
		if (!desktop) return [];
		const keys = formatAccelerator(accelerator);
		return [
			{
				id: "desktop-global-hotkey",
				type: "action",
				kind: "command",
				group: "app",
				icon: Keyboard,
				label: enabled
					? t("palette.hotkey.turnOff", "Turn off system-wide shortcut")
					: t(
							"palette.hotkey.turnOn",
							"Turn on system-wide shortcut ({{keys}})",
							{
								keys,
							},
						),
				description: t(
					"palette.hotkey.description",
					"Open the command palette from any app, even while Flow-Like is in the background",
				),
				keywords: ["global", "hotkey", "shortcut", "system", "palette"],
				action: toggle,
			},
		];
	}, [desktop, enabled, accelerator, toggle, t]);
}
