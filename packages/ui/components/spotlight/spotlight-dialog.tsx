"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ChevronRight,
	CornerDownLeft,
	ExternalLink,
	Link2,
	Loader2,
	Pin,
	PinOff,
	Search,
	Send,
	Trash2,
	X,
} from "lucide-react";
import type * as React from "react";
import {
	useCallback,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { formatChord } from "../../lib/spotlight/chords";
import {
	CHIP_PREFIX,
	SPOTLIGHT_CHIPS,
	cycleChip,
	parsePrefix,
} from "../../lib/spotlight/kinds";
import {
	type SpotlightSection,
	buildScopeSections,
	buildSections,
	flattenSearchable,
} from "../../lib/spotlight/sections";
import { cn } from "../../lib/utils";
import {
	type SpotlightItem,
	type SpotlightRecent,
	type SpotlightScope,
	activeSurface,
	itemKind,
	useSpotlightStore,
} from "../../state/spotlight-state";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogTitle,
} from "../ui/dialog";
import { Key, SpotlightRow } from "./spotlight-parts";
import {
	ActionList,
	type AskPreview,
	type PaletteAction,
	SpotlightPreview,
} from "./spotlight-preview";
import {
	BotFaceIcon,
	reportFailure,
	useScopeItems,
	useSpotlightContent,
} from "./spotlight-sources";
import { type AskBot, askBot } from "./use-ask-bots";
import { useSpotlightLabels } from "./use-spotlight-labels";

export interface SpotlightDialogProps {
	navigate: (href: string) => void;
	/** Desktop: opens an in-app route in a window of its own. */
	openInNewWindow?: (href: string) => void;
	/** A shareable link for an in-app route, where one exists. */
	linkFor?: (href: string) => string | null;
	/** Apps the palette lists, e.g. the current profile's. */
	appFilter?: (appId: string) => boolean;
	className?: string;
}

type Hint = readonly [keys: string, label: string];

function ScopeTrail({
	scopes,
	onBack,
	backLabel,
}: Readonly<{
	scopes: readonly SpotlightScope[];
	onBack: () => void;
	backLabel: string;
}>) {
	return (
		<div className="flex min-w-0 shrink items-center gap-1">
			{scopes.map((scope, index) => {
				const last = index === scopes.length - 1;
				const Icon = scope.icon;
				return (
					<span key={scope.id} className="flex min-w-0 items-center gap-1">
						{index > 0 && (
							<ChevronRight
								aria-hidden
								className="size-3.5 shrink-0 text-muted-foreground"
							/>
						)}
						<span
							className={cn(
								"flex min-w-0 items-center gap-1.5 rounded-md border border-border/70 bg-muted/50 py-0.5 pl-1 text-xs",
								last ? "pr-0.5 text-foreground" : "pr-2 text-muted-foreground",
							)}
						>
							{scope.iconUrl ? (
								<img
									src={scope.iconUrl}
									alt=""
									className="size-4 shrink-0 rounded-sm object-cover"
								/>
							) : (
								Icon && <Icon aria-hidden className="size-3.5 shrink-0" />
							)}
							<span className="max-w-40 truncate">{scope.label}</span>
							{last && (
								<button
									type="button"
									aria-label={backLabel}
									onMouseDown={(event) => event.preventDefault()}
									onClick={onBack}
									className="flex size-4 items-center justify-center rounded-sm text-muted-foreground hover:bg-background hover:text-foreground"
								>
									<X className="size-3" />
								</button>
							)}
						</span>
					</span>
				);
			})}
		</div>
	);
}

function Hints({
	left,
	right,
}: Readonly<{ left: readonly Hint[]; right: readonly Hint[] }>) {
	const render = (hints: readonly Hint[]) =>
		hints.map(([keys, label]) => (
			<span key={`${keys}:${label}`} className="flex items-center gap-1.5">
				<Key>{keys}</Key>
				<span className="truncate">{label}</span>
			</span>
		));
	return (
		<div className="hidden items-center justify-between gap-4 border-t border-border/60 px-3 py-2 text-xs text-muted-foreground sm:flex">
			<div className="flex min-w-0 items-center gap-3 overflow-hidden">
				{render(left)}
			</div>
			<div className="flex shrink-0 items-center gap-3">{render(right)}</div>
		</div>
	);
}

export function SpotlightDialog({
	navigate,
	openInNewWindow,
	linkFor,
	appFilter,
	className,
}: Readonly<SpotlightDialogProps>) {
	const { t } = useTranslation();
	const labels = useSpotlightLabels();
	const listId = useId();
	const inputRef = useRef<HTMLInputElement>(null);
	const selectedRef = useRef<HTMLDivElement>(null);
	const scrollOnSelect = useRef(false);

	const isOpen = useSpotlightStore((state) => state.isOpen);
	const query = useSpotlightStore((state) => state.query);
	const chip = useSpotlightStore((state) => state.chip);
	const scopes = useSpotlightStore((state) => state.scopes);
	const pendingItemId = useSpotlightStore((state) => state.pendingItemId);
	const staticItems = useSpotlightStore((state) => state.staticItems);
	const dynamicItems = useSpotlightStore((state) => state.dynamicItems);
	const groups = useSpotlightStore((state) => state.groups);
	const recents = useSpotlightStore((state) => state.recents);
	const pinned = useSpotlightStore((state) => state.pinned);
	const frecency = useSpotlightStore((state) => state.frecency);
	const askBotKey = useSpotlightStore((state) => state.askBot);
	const attachSurface = useSpotlightStore((state) => state.attachSurface);
	const surfaces = useSpotlightStore((state) => state.surfaces);

	const scope = scopes.at(-1);
	const selectionKey = [
		isOpen,
		scopes.map((entry) => entry.id).join("/"),
		chip,
		query,
	].join("\u0000");
	const [selection, setSelection] = useState({
		key: "",
		index: 0,
		actions: false,
	});
	const keyed = selection.key === selectionKey;
	const selected = keyed ? selection.index : 0;
	const actionsMode = keyed && selection.actions;
	const setSelected = useCallback(
		(index: number) =>
			setSelection({ key: selectionKey, index, actions: false }),
		[selectionKey],
	);
	const setActionsMode = useCallback(
		(actions: boolean) =>
			setSelection((previous) => ({
				key: selectionKey,
				index: previous.key === selectionKey ? previous.index : 0,
				actions,
			})),
		[selectionKey],
	);
	const [activeAction, setActiveAction] = useState(0);
	const [busy, setBusy] = useState(false);

	const registered = useMemo(
		() => [...staticItems, ...Array.from(dynamicItems.values()).flat()],
		[staticItems, dynamicItems],
	);
	const content = useSpotlightContent({
		open: isOpen,
		query: scope ? "" : query,
		navigate,
		searchStore: !scope && (chip === "all" || chip === "build"),
		appFilter,
	});
	const items = useMemo(
		() => [...registered, ...content.items],
		[registered, content.items],
	);
	const scoped = useScopeItems(scope, navigate, content.askBots, isOpen);

	const surface = useMemo(() => activeSurface(surfaces), [surfaces]);
	const scopeBot =
		scope?.type === "bot"
			? content.askBots.find((bot) => bot.key === scope.botKey)
			: undefined;
	const currentBot =
		scopeBot ??
		content.askBots.find((bot) => bot.key === askBotKey) ??
		content.askBots[0];
	const attachable = scope?.pointedAt ?? surface?.pointedAt;
	const pointedAt = attachSurface ? attachable : undefined;
	const asksHere = scope?.type !== "prompt" && scope?.type !== "items";

	const ask = useCallback(
		(bot: AskBot) => {
			const state = useSpotlightStore.getState();
			if (!scopeBot) state.setAskBot(bot.key);
			askBot(bot, state.query, pointedAt);
			state.close();
		},
		[scopeBot, pointedAt],
	);

	const askRow = useCallback(
		(bot: AskBot): SpotlightItem => ({
			id: `ask:${bot.key}`,
			type: "ai",
			kind: "ask",
			label: t("palette.ask.row", "Ask {{name}}", { name: bot.name }),
			context: query.trim() ? `“${query.trim()}”` : bot.description,
			avatar: <BotFaceIcon bot={bot} />,
			shortcut:
				bot.key === currentBot?.key ? formatChord("mod+enter") : undefined,
			action: () => ask(bot),
		}),
		[t, query, currentBot, ask],
	);

	const fromSnapshot = useCallback(
		(recent: SpotlightRecent): SpotlightItem | null => {
			const href = recent.href;
			if (!href) return null;
			return {
				id: recent.id,
				type: "recent",
				kind: recent.kind,
				label: recent.label,
				context: recent.context,
				iconUrl: recent.iconUrl,
				href,
				action: () => navigate(href),
			};
		},
		[navigate],
	);

	const sections = useMemo<SpotlightSection[]>(() => {
		if (!isOpen) return [];
		if (scope?.type === "prompt") {
			const text = query.trim();
			return [
				{
					id: "prompt",
					title: scope.hint ?? scope.label,
					items: scope.actions.map((action) => ({
						id: `prompt:${scope.id}:${action.id}`,
						type: "action",
						kind: "option",
						label: action.label(text || "…"),
						description: action.description,
						icon: action.icon,
						disabled: !text,
						action: () => action.run(text),
					})),
				},
			];
		}
		if (scope)
			return buildScopeSections({
				items: scoped.items,
				query,
				scopeLabel: scope.label,
				ask: asksHere && currentBot ? askRow(currentBot) : null,
				labels,
				kindOf: itemKind,
			});
		const askRows = currentBot
			? chip === "ask"
				? [
						askRow(currentBot),
						...content.askBots
							.filter((bot) => bot.key !== currentBot.key)
							.map(askRow),
					]
				: [askRow(currentBot)]
			: [];
		return buildSections({
			items,
			groups,
			query,
			chip,
			recents,
			pinned,
			frecency,
			askRows,
			labels,
			fromSnapshot,
			kindOf: itemKind,
		});
	}, [
		isOpen,
		scope,
		query,
		scoped.items,
		asksHere,
		currentBot,
		askRow,
		labels,
		chip,
		content.askBots,
		items,
		groups,
		recents,
		pinned,
		frecency,
		fromSnapshot,
	]);

	const rows = useMemo(
		() => sections.flatMap((section) => section.items),
		[sections],
	);
	const selectedIndex = Math.max(0, Math.min(selected, rows.length - 1));
	const current = rows[selectedIndex];

	useEffect(() => {
		if (!isOpen || !pendingItemId) return;
		const found = flattenSearchable(items).find(
			(item) => item.id === pendingItemId,
		);
		if (!found) return;
		const state = useSpotlightStore.getState();
		state.clearPendingItem();
		if (found.scope) state.pushScope(found.scope);
	}, [isOpen, pendingItemId, items]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: scrolls after the selected row re-renders
	useEffect(() => {
		if (!scrollOnSelect.current) return;
		scrollOnSelect.current = false;
		selectedRef.current?.scrollIntoView({ block: "nearest" });
	}, [selectedIndex, sections]);

	const failed = t("palette.failed", "That did not work. Try again.");

	const run = useCallback(
		async (
			item: SpotlightItem,
			fn: SpotlightItem["action"] = item.action,
			keepOpen = item.keepOpen,
		) => {
			if (item.disabled) return;
			const state = useSpotlightStore.getState();
			state.recordItemUsage(item);
			if (!keepOpen) state.close();
			try {
				await fn();
			} catch (error) {
				reportFailure(error, failed);
			}
		},
		[failed],
	);

	const runPrompt = useCallback(
		async (item: SpotlightItem) => {
			setBusy(true);
			try {
				if ((await item.action()) !== false)
					useSpotlightStore.getState().close();
			} catch (error) {
				reportFailure(error, failed);
			} finally {
				setBusy(false);
			}
		},
		[failed],
	);

	const drill = useCallback((item: SpotlightItem) => {
		if (!item.scope) return;
		const state = useSpotlightStore.getState();
		state.recordItemUsage(item.id);
		scrollOnSelect.current = true;
		state.pushScope(item.scope);
	}, []);

	const activate = useCallback(
		(item: SpotlightItem | undefined) => {
			if (!item || item.disabled || busy) return;
			if (scope?.type === "prompt") {
				void runPrompt(item);
				return;
			}
			if (item.scope && !item.href) {
				drill(item);
				return;
			}
			void run(item);
		},
		[busy, scope, runPrompt, drill, run],
	);

	const actionsFor = useCallback(
		(item: SpotlightItem | undefined): PaletteAction[] => {
			if (!item) return [];
			const kind = itemKind(item);
			const drillsOnEnter = Boolean(item.scope && !item.href);
			const list: PaletteAction[] = [
				{
					id: "open",
					label: drillsOnEnter
						? t("palette.action.choose", "Choose…")
						: (item.openLabel ?? labels.open(kind)),
					icon: CornerDownLeft,
					keys: formatChord("enter"),
					run: () => activate(item),
				},
			];
			if (kind === "ask" || scope?.type === "prompt") return list;
			if (item.scope && !drillsOnEnter)
				list.push({
					id: "inside",
					label: t("palette.action.lookInside", "Look inside"),
					icon: ChevronRight,
					keys: "→",
					run: () => drill(item),
				});
			for (const action of item.actions ?? [])
				list.push({
					id: `item:${action.id}`,
					label: action.label,
					icon: action.icon,
					keys: action.key ? formatChord(`${action.key}+enter`) : undefined,
					tone: action.tone,
					run: () => void run(item, action.run, action.keepOpen),
				});
			const href = item.href;
			if (href && openInNewWindow)
				list.push({
					id: "window",
					label: t("palette.action.newWindow", "Open in a new window"),
					icon: ExternalLink,
					run: () => void run(item, () => openInNewWindow(href)),
				});
			const link = href && linkFor ? linkFor(href) : null;
			if (link)
				list.push({
					id: "copy",
					label: t("palette.action.copyLink", "Copy link"),
					icon: Link2,
					run: () =>
						void run(item, async () => {
							await navigator.clipboard.writeText(link);
							toast.success(t("palette.linkCopied", "Link copied"));
						}),
				});
			if (kind !== "option") {
				const isPinned = pinned.some((pin) => pin.id === item.id);
				list.push({
					id: "pin",
					label: isPinned
						? t("palette.action.unpin", "Unpin")
						: t("palette.action.pin", "Pin to the top"),
					icon: isPinned ? PinOff : Pin,
					run: () => useSpotlightStore.getState().togglePin(item),
				});
			}
			if (recents.some((recent) => recent.id === item.id))
				list.push({
					id: "forget",
					label: t("palette.action.forget", "Remove from recents"),
					icon: Trash2,
					tone: "danger",
					run: () => useSpotlightStore.getState().removeRecent(item.id),
				});
			return list;
		},
		[
			t,
			labels,
			activate,
			scope,
			drill,
			run,
			openInNewWindow,
			linkFor,
			pinned,
			recents,
		],
	);

	const actions = useMemo(() => actionsFor(current), [actionsFor, current]);

	const cycleBot = useCallback(
		(direction: 1 | -1) => {
			const bots = content.askBots;
			if (!bots.length || !currentBot) return;
			const index = bots.findIndex((bot) => bot.key === currentBot.key);
			const next = bots[(index + direction + bots.length) % bots.length];
			useSpotlightStore.getState().setAskBot(next.key);
		},
		[content.askBots, currentBot],
	);

	const stepBack = useCallback(
		(event: KeyboardEvent) => {
			event.preventDefault();
			const state = useSpotlightStore.getState();
			if (actionsMode) setActionsMode(false);
			else if (state.scopes.length) state.popScope();
			else if (state.query) state.setQuery("");
			else if (state.chip !== "all") state.setChip("all");
			else state.close();
		},
		[actionsMode, setActionsMode],
	);

	const onChange = (value: string) => {
		scrollOnSelect.current = true;
		const state = useSpotlightStore.getState();
		if (!scope && state.query === "" && state.chip === "all") {
			const prefixed = parsePrefix(value);
			if (prefixed) {
				state.setChip(prefixed.chip);
				state.setQuery(prefixed.rest);
				return;
			}
		}
		state.setQuery(value);
	};

	const onKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
		const { key } = event;
		const mod = event.metaKey || event.ctrlKey;
		const vertical = key === "ArrowDown" || key === "ArrowUp";
		const step = key === "ArrowDown" ? 1 : -1;
		scrollOnSelect.current = true;
		if (actionsMode) {
			if (vertical) {
				event.preventDefault();
				if (actions.length)
					setActiveAction(
						(index) => (index + step + actions.length) % actions.length,
					);
			} else if (key === "Enter") {
				event.preventDefault();
				setActionsMode(false);
				actions[activeAction]?.run();
			} else if (mod && key.toLowerCase() === "k") {
				event.preventDefault();
				setActionsMode(false);
			}
			return;
		}
		if (mod && key.toLowerCase() === "k") {
			event.preventDefault();
			if (actions.length) {
				setActionsMode(true);
				setActiveAction(0);
			}
			return;
		}
		if (vertical) {
			event.preventDefault();
			if (rows.length)
				setSelected((rows.length + selectedIndex + step) % rows.length);
			return;
		}
		if (key === "Enter") {
			if (event.nativeEvent.isComposing) return;
			event.preventDefault();
			if (mod) {
				if (asksHere && currentBot) ask(currentBot);
				return;
			}
			if (!current) return;
			if (event.shiftKey || event.altKey) {
				const want = event.shiftKey ? "shift" : "alt";
				const action = current.actions?.find((entry) => entry.key === want);
				if (action) void run(current, action.run, action.keepOpen);
				return;
			}
			activate(current);
			return;
		}
		if (
			event.altKey &&
			(key === "ArrowLeft" || key === "ArrowRight") &&
			current &&
			itemKind(current) === "ask" &&
			chip !== "ask" &&
			!scopeBot
		) {
			event.preventDefault();
			cycleBot(key === "ArrowRight" ? 1 : -1);
			return;
		}
		const input = event.currentTarget;
		const caretAtEnd =
			input.selectionStart === input.value.length &&
			input.selectionEnd === input.value.length;
		if (
			key === "ArrowRight" &&
			!event.shiftKey &&
			current?.scope &&
			caretAtEnd
		) {
			event.preventDefault();
			drill(current);
			return;
		}
		if (key === "Tab") {
			event.preventDefault();
			if (!scope)
				useSpotlightStore
					.getState()
					.setChip(cycleChip(chip, event.shiftKey ? -1 : 1));
			return;
		}
		if (key === "Backspace" && input.value === "") {
			const state = useSpotlightStore.getState();
			if (scope) {
				event.preventDefault();
				state.popScope();
			} else if (chip !== "all") {
				event.preventDefault();
				state.setChip("all");
			}
		}
	};

	const hints = useMemo((): { left: Hint[]; right: Hint[] } => {
		const esc = formatChord("escape");
		if (actionsMode)
			return {
				left: [
					["↑↓", t("palette.hint.chooseAction", "Choose an action")],
					[formatChord("enter"), t("palette.hint.run", "Run it")],
				],
				right: [[esc, t("palette.hint.backToResults", "Back to results")]],
			};
		const left: Hint[] = [];
		for (const action of actions) {
			if (!action.keys) continue;
			left.push([action.keys, action.label]);
		}
		if (current && itemKind(current) === "ask" && chip !== "ask" && !scopeBot)
			left.push([
				formatChord("alt+arrowright"),
				t("palette.hint.nextBot", "Next bot"),
			]);
		if (actions.length > 1)
			left.push([formatChord("mod+k"), t("palette.hint.actions", "Actions")]);
		const right: Hint[] = scope
			? [
					[formatChord("backspace"), t("palette.hint.back", "Back")],
					[esc, t("palette.hint.close", "Close")],
				]
			: [
					[formatChord("tab"), t("palette.hint.filter", "Filter")],
					...(currentBot
						? ([
								[
									formatChord("mod+enter"),
									t("palette.ask.row", "Ask {{name}}", {
										name: currentBot.name,
									}),
								],
							] as Hint[])
						: []),
					[esc, t("palette.hint.close", "Close")],
				];
		return { left, right };
	}, [actionsMode, actions, current, chip, scopeBot, scope, currentBot, t]);

	const askPreview = useMemo<AskPreview | undefined>(() => {
		if (!current || itemKind(current) !== "ask" || !currentBot)
			return undefined;
		const rowBot =
			content.askBots.find((bot) => current.id === `ask:${bot.key}`) ??
			currentBot;
		return {
			question: query.trim(),
			bots: chip === "ask" || scopeBot ? [] : content.askBots,
			current: rowBot.key,
			onPickBot: (key) => useSpotlightStore.getState().setAskBot(key),
			attach: attachable
				? {
						label: attachable.label,
						on: attachSurface,
						toggle: () =>
							useSpotlightStore.getState().setAttachSurface(!attachSurface),
					}
				: undefined,
		};
	}, [
		current,
		currentBot,
		content.askBots,
		query,
		chip,
		scopeBot,
		attachable,
		attachSurface,
	]);

	const placeholder =
		scope?.placeholder ??
		(scope
			? t("palette.placeholder.scope", "Search in {{scope}}…", {
					scope: scope.label,
				})
			: chip === "ask"
				? t("palette.placeholder.ask", "Ask a question…")
				: t(
						"palette.placeholder.default",
						"Search apps, boards, bots and settings, or ask a question",
					));
	const loading = busy || content.loading || scoped.loading;
	const activeId = current ? `${listId}-${selectedIndex}` : undefined;
	const moreLabel = t("palette.action.more", "More actions");
	let rowIndex = 0;

	return (
		<Dialog
			open={isOpen}
			onOpenChange={(open) => !open && useSpotlightStore.getState().close()}
		>
			<DialogContent
				showCloseButton={false}
				onEscapeKeyDown={stepBack}
				onOpenAutoFocus={(event) => {
					event.preventDefault();
					inputRef.current?.focus();
				}}
				className={cn(
					"top-[12vh] translate-y-0 gap-0 overflow-hidden p-0 sm:max-w-[780px] w-[calc(100vw-2rem)] bg-popover/95",
					"max-sm:top-auto max-sm:bottom-0 max-sm:left-0 max-sm:h-[88dvh] max-sm:w-full max-sm:max-w-full max-sm:translate-x-0 max-sm:rounded-b-none max-sm:pb-[var(--fl-safe-bottom,0px)]",
					className,
				)}
			>
				<DialogTitle className="sr-only">
					{t("palette.title", "Command palette")}
				</DialogTitle>
				<DialogDescription className="sr-only">
					{t(
						"palette.description",
						"Search apps, boards, bots, settings and commands, or ask a bot.",
					)}
				</DialogDescription>

				<div className="flex h-12 shrink-0 items-center gap-2 border-b border-border/60 px-3">
					{scope ? (
						<ScopeTrail
							scopes={scopes}
							onBack={() => useSpotlightStore.getState().popScope()}
							backLabel={t("palette.hint.back", "Back")}
						/>
					) : (
						<Search
							aria-hidden
							className="size-4 shrink-0 text-muted-foreground"
						/>
					)}
					<input
						ref={inputRef}
						value={query}
						onChange={(event) => onChange(event.target.value)}
						onKeyDown={onKeyDown}
						placeholder={placeholder}
						role="combobox"
						aria-expanded
						aria-controls={listId}
						aria-activedescendant={activeId}
						aria-autocomplete="list"
						autoComplete="off"
						autoCorrect="off"
						spellCheck={false}
						className="h-full min-w-0 flex-1 bg-transparent text-[15px] outline-none placeholder:text-muted-foreground"
					/>
					{loading && (
						<Loader2
							aria-label={t("palette.loading", "Loading")}
							className="size-4 shrink-0 animate-spin text-muted-foreground"
						/>
					)}
					<Key className="hidden sm:inline-flex">{formatChord("escape")}</Key>
				</div>

				{!scope && (
					<div
						role="toolbar"
						aria-label={t("palette.filters", "Filters")}
						className="flex shrink-0 gap-1 overflow-x-auto border-b border-border/60 px-3 py-1.5 [scrollbar-width:none]"
					>
						{SPOTLIGHT_CHIPS.map((entry) => {
							const on = chip === entry;
							const prefix = CHIP_PREFIX[entry];
							return (
								<button
									key={entry}
									type="button"
									aria-pressed={on}
									onMouseDown={(event) => event.preventDefault()}
									onClick={() => useSpotlightStore.getState().setChip(entry)}
									className={cn(
										"flex shrink-0 items-center gap-1 rounded-full border px-2.5 py-0.5 text-xs",
										on
											? "border-primary/50 bg-accent text-foreground"
											: "border-transparent text-muted-foreground hover:text-foreground",
									)}
								>
									{labels.chip(entry)}
									{prefix && (
										<span className="font-mono text-[10px] opacity-60">
											{prefix}
										</span>
									)}
								</button>
							);
						})}
					</div>
				)}

				<div className="flex min-h-0 flex-1 sm:h-[min(440px,calc(100dvh-16rem))] sm:flex-none">
					{actionsMode && (
						<div className="min-h-0 flex-1 overflow-y-auto p-3 md:hidden">
							<ActionList
								actions={actions}
								activeIndex={activeAction}
								focused
							/>
						</div>
					)}
					<div
						id={listId}
						// biome-ignore lint/a11y/useSemanticElements: a combobox listbox; the input keeps focus and points at rows through aria-activedescendant
						role="listbox"
						tabIndex={-1}
						aria-label={t("palette.results", "Results")}
						className={cn(
							"min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain py-1.5",
							actionsMode && "max-md:hidden",
						)}
					>
						{sections.map((section) => (
							<div
								key={section.id}
								// biome-ignore lint/a11y/useSemanticElements: an option group inside the listbox, not a form fieldset
								role="group"
								aria-labelledby={`${listId}-${section.id}`}
							>
								<div
									id={`${listId}-${section.id}`}
									className="px-4 pb-1 pt-2.5 text-[11px] font-medium uppercase tracking-wide text-muted-foreground"
								>
									{section.title}
								</div>
								{section.items.map((item) => {
									const index = rowIndex++;
									const kind = itemKind(item);
									return (
										<SpotlightRow
											key={`${section.id}:${item.id}`}
											id={`${listId}-${index}`}
											item={item}
											query={query}
											selected={index === selectedIndex}
											selectedRef={selectedRef}
											kindLabel={labels.kind}
											onHover={() => setSelected(index)}
											onPick={() => activate(item)}
											onMore={
												kind === "ask" || scope?.type === "prompt"
													? undefined
													: () => {
															setSelected(index);
															setActiveAction(0);
															setActionsMode(true);
														}
											}
											moreLabel={moreLabel}
										/>
									);
								})}
							</div>
						))}
						{rows.length === 0 && (
							<p className="px-4 py-10 text-center text-sm text-muted-foreground">
								{loading
									? t("palette.loading", "Loading")
									: scope
										? t("palette.emptyScope", "Nothing in {{scope}} yet.", {
												scope: scope.label,
											})
										: t("palette.empty", "Nothing to show here yet.")}
							</p>
						)}
					</div>
					<SpotlightPreview
						item={current}
						kindLabel={labels.kind}
						actions={actions}
						activeAction={activeAction}
						actionsFocused={actionsMode}
						ask={askPreview}
						className="hidden w-[280px] shrink-0 border-l border-border/60 md:flex"
					/>
				</div>

				{currentBot && asksHere && (
					<div className="shrink-0 border-t border-border/60 p-2 sm:hidden">
						<button
							type="button"
							onMouseDown={(event) => event.preventDefault()}
							onClick={() => ask(currentBot)}
							className="flex w-full items-center gap-2 rounded-xl bg-muted/70 px-3 py-2 text-left text-sm"
						>
							<span className="flex size-6 items-center justify-center overflow-hidden">
								<BotFaceIcon bot={currentBot} size={24} />
							</span>
							<span className="min-w-0 flex-1 truncate">
								{query.trim()
									? t("palette.ask.row", "Ask {{name}}", {
											name: currentBot.name,
										})
									: t("palette.ask.chatWith", "Chat with {{name}}", {
											name: currentBot.name,
										})}
							</span>
							<Send aria-hidden className="size-4 text-muted-foreground" />
						</button>
					</div>
				)}

				<Hints left={hints.left} right={hints.right} />
			</DialogContent>
		</Dialog>
	);
}
