"use client";

import { useTranslation } from "@flow-like/locales";
import { useMemo } from "react";
import type { SpotlightChip, SpotlightKind } from "../../lib/spotlight/kinds";
import type { SectionLabels } from "../../lib/spotlight/sections";

export interface SpotlightLabels extends SectionLabels {
	chip: (chip: SpotlightChip) => string;
	open: (kind: SpotlightKind) => string;
}

export function useSpotlightLabels(): SpotlightLabels {
	const { t } = useTranslation();
	return useMemo(() => {
		const kinds: Record<SpotlightKind, [string, string, string]> = {
			app: [
				t("palette.kind.app", "App"),
				t("palette.kinds.app", "Apps"),
				t("palette.open.default", "Open"),
			],
			board: [
				t("palette.kind.board", "Board"),
				t("palette.kinds.board", "Boards"),
				t("palette.open.default", "Open"),
			],
			page: [
				t("palette.kind.page", "Page"),
				t("palette.kinds.page", "Pages"),
				t("palette.open.default", "Open"),
			],
			node: [
				t("palette.kind.node", "Node"),
				t("palette.kinds.node", "Nodes"),
				t("palette.open.node", "Show on the board"),
			],
			table: [
				t("palette.kind.table", "Table"),
				t("palette.kinds.table", "Tables"),
				t("palette.open.table", "Open in Data Studio"),
			],
			event: [
				t("palette.kind.event", "Event"),
				t("palette.kinds.event", "Events"),
				t("palette.open.default", "Open"),
			],
			template: [
				t("palette.kind.template", "Template"),
				t("palette.kinds.template", "Templates"),
				t("palette.open.default", "Open"),
			],
			run: [
				t("palette.kind.run", "Run"),
				t("palette.kinds.run", "Runs"),
				t("palette.open.run", "Open run"),
			],
			store: [
				t("palette.kind.store", "Explore"),
				t("palette.kinds.store", "In Explore"),
				t("palette.open.default", "Open"),
			],
			bot: [
				t("palette.kind.bot", "Bot"),
				t("palette.kinds.bot", "Bots"),
				t("palette.open.bot", "Open in Bots"),
			],
			chat: [
				t("palette.kind.chat", "Chat"),
				t("palette.kinds.chat", "Chats"),
				t("palette.open.chat", "Open chat"),
			],
			person: [
				t("palette.kind.person", "Person"),
				t("palette.kinds.person", "People"),
				t("palette.open.default", "Open"),
			],
			device: [
				t("palette.kind.device", "Device"),
				t("palette.kinds.device", "Devices"),
				t("palette.open.default", "Open"),
			],
			nav: [
				t("palette.kind.nav", "Go to"),
				t("palette.kinds.nav", "Go to"),
				t("palette.open.default", "Open"),
			],
			setting: [
				t("palette.kind.setting", "Setting"),
				t("palette.kinds.setting", "Settings"),
				t("palette.open.default", "Open"),
			],
			command: [
				t("palette.kind.command", "Command"),
				t("palette.kinds.command", "Commands"),
				t("palette.open.command", "Run"),
			],
			option: [
				t("palette.kind.option", "Option"),
				t("palette.kinds.option", "Options"),
				t("palette.open.option", "Choose"),
			],
			doc: [
				t("palette.kind.doc", "Docs"),
				t("palette.kinds.doc", "Docs"),
				t("palette.open.doc", "Open in the browser"),
			],
			ask: [
				t("palette.kind.ask", "Ask"),
				t("palette.kinds.ask", "Ask a bot"),
				t("palette.open.ask", "Ask"),
			],
		};
		const chips: Record<SpotlightChip, string> = {
			all: t("palette.chip.all", "All"),
			build: t("palette.chip.build", "Apps & boards"),
			data: t("palette.chip.data", "Data & runs"),
			bots: t("palette.chip.bots", "Bots & chats"),
			settings: t("palette.chip.settings", "Settings"),
			commands: t("palette.chip.commands", "Commands"),
			ask: t("palette.chip.ask", "Ask a bot"),
		};
		return {
			kind: (kind) => kinds[kind][0],
			plural: (kind) => kinds[kind][1],
			open: (kind) => kinds[kind][2],
			chip: (chip) => chips[chip],
			topHit: t("palette.section.topHit", "Top hit"),
			results: t("palette.section.results", "Results"),
			related: t("palette.section.related", "Related"),
			askABot: t("palette.section.askABot", "Ask a bot"),
			askTypeQuestion: t(
				"palette.section.askTypeQuestion",
				"Ask a bot · type your question",
			),
			nothingMatches: (query) =>
				t(
					"palette.section.nothingMatches",
					"Nothing matches “{{query}}”. Ask a bot instead:",
					{ query },
				),
			nothingIn: (scope, query) =>
				t(
					"palette.section.nothingIn",
					"Nothing in {{scope}} matches “{{query}}”",
					{
						scope,
						query,
					},
				),
			pinned: t("palette.section.pinned", "Pinned"),
			recent: t("palette.section.recent", "Recent"),
			bots: t("palette.section.bots", "Your bots"),
			places: t("palette.section.places", "Go to"),
			chats: t("palette.section.chats", "Recent chats"),
		} satisfies SpotlightLabels;
	}, [t]);
}
