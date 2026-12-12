"use client";

import { History, type LucideIcon } from "lucide-react";
import { useEffect, useMemo, useRef } from "react";
import {
	formatChord,
	isEditableTarget,
	matchesChord,
} from "../../../lib/spotlight/chords";
import {
	type SpotlightItem,
	useSpotlightStore,
} from "../../../state/spotlight-state";
import { boardScope } from "../../spotlight/spotlight-sources";

/**
 * Where a command is visible, besides the palette.
 *
 * Required, and deliberately so: a command with no declared surface is reachable
 * only by search, which is how Templates and Auto Layout silently lost their
 * buttons when the dock was replaced. `"palette"` is still a valid answer — it
 * just has to be an answer.
 */
export type IBoardCommandSurface =
	/** Activity rail, upper group — regions of the shell. */
	| "rail"
	/** Activity rail, lower group — navigation and assistants. */
	| "rail-bottom"
	/** Editor tab strip — actions on the open document. */
	| "editor"
	/** Status bar, wired by the shell itself. */
	| "status"
	/** Reachable by chord and search only. */
	| "palette";

export interface IBoardCommand {
	id: string;
	title: string;
	icon?: LucideIcon;
	/** Chord in `mod+shift+k` form. `mod` is ⌘ on Apple platforms, Ctrl elsewhere. */
	shortcut?: string;
	keywords?: string[];
	description?: string;
	surface: IBoardCommandSurface;
	run: () => void;
	/** Commands are hidden from the palette while this is false, and their chord is inert. */
	when?: boolean;
}

/** The commands a given surface renders, in registry order. */
export function commandsFor(
	commands: readonly IBoardCommand[],
	surface: IBoardCommandSurface,
): IBoardCommand[] {
	return commands.filter(
		(command) => command.surface === surface && command.when !== false,
	);
}

const SPOTLIGHT_SOURCE = "flow-board";
const SPOTLIGHT_GROUP = "board";
const SPOTLIGHT_SURFACE = "flow-board";

/** `mod+shift+p` → `⌘⇧P`, for the tooltip and the palette row. */
export function formatShortcut(shortcut: string): string {
	return formatChord(shortcut);
}

export interface IBoardCommandContext {
	appId: string;
	boardId: string;
	/** The board's name: the palette's heading for these commands. */
	name?: string;
	/** Heading while the name is unknown. */
	fallbackName: string;
	/** Label of the row that lists the board's pages and recent runs. */
	runsLabel: string;
}

/**
 * One registry behind three surfaces: the activity rail renders from it, the
 * chords are bound from it, and every entry is contributed to the palette as
 * this page's commands, listed first while its field is empty.
 */
export function useBoardCommands(
	commands: IBoardCommand[],
	context?: IBoardCommandContext,
): void {
	const commandsRef = useRef(commands);
	commandsRef.current = commands;

	const enabled = useMemo(
		() => commands.filter((command) => command.when !== false),
		[commands],
	);

	const appId = context?.appId;
	const boardId = context?.boardId;
	const label = context?.name || context?.fallbackName || "";
	const runsLabel = context?.runsLabel ?? "";

	useEffect(() => {
		const store = useSpotlightStore.getState();
		store.registerGroup({
			id: SPOTLIGHT_GROUP,
			label,
			context: true,
			priority: 10,
		});
		const items: SpotlightItem[] = enabled.map((command) => ({
			id: `board:${command.id}`,
			type: "action",
			kind: "command",
			label: command.title,
			description: command.description,
			icon: command.icon,
			keywords: command.keywords,
			shortcut: command.shortcut ? formatChord(command.shortcut) : undefined,
			group: SPOTLIGHT_GROUP,
			action: () => command.run(),
		}));
		if (appId && boardId)
			items.push({
				id: `board:${appId}:${boardId}:runs`,
				type: "action",
				kind: "run",
				label: runsLabel,
				icon: History,
				group: SPOTLIGHT_GROUP,
				keywords: ["runs", "history", "logs", "pages", "failed"],
				action: () => {},
				scope: boardScope(appId, boardId, label),
			});
		store.registerDynamicItems(SPOTLIGHT_SOURCE, items);
		return () => {
			const current = useSpotlightStore.getState();
			current.unregisterDynamicItems(SPOTLIGHT_SOURCE);
			current.unregisterGroup(SPOTLIGHT_GROUP);
		};
	}, [enabled, appId, boardId, label, runsLabel]);

	useEffect(() => {
		if (!appId || !boardId) return;
		useSpotlightStore.getState().registerSurface(SPOTLIGHT_SURFACE, {
			pointedAt: { kind: "board", app_id: appId, board_id: boardId, label },
			appId,
			boardId,
			rank: 2,
		});
		return () =>
			useSpotlightStore.getState().unregisterSurface(SPOTLIGHT_SURFACE);
	}, [appId, boardId, label]);

	useEffect(() => {
		const onKeyDown = (event: KeyboardEvent) => {
			if (isEditableTarget(event.target)) return;
			if (useSpotlightStore.getState().isOpen) return;
			for (const command of commandsRef.current) {
				if (!command.shortcut || command.when === false) continue;
				if (!matchesChord(event, command.shortcut)) continue;
				event.preventDefault();
				event.stopPropagation();
				command.run();
				return;
			}
		};
		window.addEventListener("keydown", onKeyDown);
		return () => window.removeEventListener("keydown", onKeyDown);
	}, []);
}
