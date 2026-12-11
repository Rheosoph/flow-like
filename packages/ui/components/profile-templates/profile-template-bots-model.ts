import { createId } from "@paralleldrive/cuid2";
import type { ITemplateBot } from "../../lib/schema/profile/profile";
import {
	type BotCapability,
	FLOWPILOT_CAPABILITY,
	isBotCapabilityAvailable,
} from "../../state/backend-state/bot-state";
import type { BotPreset } from "../bots-tab/editor/bot-presets";

export const MAX_TEMPLATE_BOTS = 20;
/** Mirrors `normalize_template_bots` in the API's profile template validation. */
export const TEMPLATE_BOT_NAME_MAX = 64;
export const TEMPLATE_BOT_DESCRIPTION_MAX = 500;
export const TEMPLATE_BOT_INSTRUCTIONS_MAX = 8000;
export const TEMPLATE_BOT_MAX_FALLBACKS = 3;

export function createBlankTemplateBot(
	name = "Workspace Assistant",
): ITemplateBot {
	return {
		id: createId(),
		name: name.slice(0, TEMPLATE_BOT_NAME_MAX),
		description: null,
		instructions: null,
		appearance: { kind: "pip" },
		preset_id: null,
		model: { primary: null, fallbacks: [] },
		embedding_model: null,
		stt_model: null,
		tts_model: null,
		image_model: null,
		vision_model: null,
		subtask_model: null,
		classification: null,
		capabilities: ["memory", "profile_apps"],
		location: "server",
		app_ids: [],
		others_can_invite: true,
	};
}

export function createTemplateBotFromPreset(
	preset: BotPreset,
	texts: { name: string; description: string; instructions: string },
): ITemplateBot {
	const location = preset.location === "desktop" ? "desktop" : "server";
	const capabilities = Array.from(
		new Set([
			"memory",
			"profile_apps",
			...preset.capabilities.filter(
				(capability) =>
					capability !== FLOWPILOT_CAPABILITY &&
					isBotCapabilityAvailable(capability, location),
			),
		]),
	);
	return {
		id: createId(),
		name: texts.name.slice(0, TEMPLATE_BOT_NAME_MAX),
		description:
			texts.description.slice(0, TEMPLATE_BOT_DESCRIPTION_MAX) || null,
		instructions:
			texts.instructions.slice(0, TEMPLATE_BOT_INSTRUCTIONS_MAX) || null,
		appearance: structuredClone(preset.appearance) as unknown as Record<
			string,
			unknown
		>,
		preset_id: preset.id,
		model: { primary: null, fallbacks: [] },
		embedding_model: null,
		stt_model: null,
		tts_model: null,
		image_model: null,
		vision_model: null,
		subtask_model: null,
		classification: preset.classification
			? structuredClone(preset.classification)
			: null,
		capabilities,
		location,
		app_ids: [],
		others_can_invite: true,
	};
}

export function normalizeCapabilitiesForLocation(
	capabilities: readonly string[],
	location: "server" | "desktop",
): string[] {
	return Array.from(
		new Set(
			capabilities.filter(
				(capability) =>
					capability !== FLOWPILOT_CAPABILITY &&
					isBotCapabilityAvailable(capability as BotCapability, location),
			),
		),
	);
}

/**
 * Gives every bot a unique id and drops app ids the template no longer links.
 * Returns the input array unchanged when nothing needed fixing.
 */
export function reconcileTemplateBots(
	bots: readonly ITemplateBot[],
	templateAppIds: ReadonlySet<string>,
): readonly ITemplateBot[] {
	const seen = new Set<string>();
	let changed = false;
	const next = bots.map((bot) => {
		let id = bot.id.trim();
		if (!id || seen.has(id)) id = createId();
		seen.add(id);
		const appIds = bot.app_ids.filter((appId) => templateAppIds.has(appId));
		if (id === bot.id && appIds.length === bot.app_ids.length) return bot;
		changed = true;
		return { ...bot, id, app_ids: appIds };
	});
	return changed ? next : bots;
}
