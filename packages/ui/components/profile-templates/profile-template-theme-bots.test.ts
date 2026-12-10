import { describe, expect, test } from "bun:test";
import {
	PROFILE_THEME_TRANSLATION,
	describeProfileTheme,
} from "../../lib/profile-themes";
import { IThemes } from "../../types";
import { BOT_PRESETS } from "../bots-tab/editor/bot-presets";
import { parseProfileTheme } from "../settings/profile/profile-theme";
import {
	createBlankTemplateBot,
	createTemplateBotFromPreset,
} from "./profile-template-bots-model";

describe("profile themes catalog", () => {
	test("maps every built-in theme preset except Flow Like default", () => {
		expect(PROFILE_THEME_TRANSLATION[IThemes.FLOW_LIKE]).toBeUndefined();
		const ocean = PROFILE_THEME_TRANSLATION[IThemes.OCEAN_BREEZE];
		expect(ocean).toBeDefined();
		expect(ocean?.id).toBe(IThemes.OCEAN_BREEZE);

		for (const themeName of Object.values(IThemes)) {
			if (themeName === IThemes.FLOW_LIKE) continue;
			expect(PROFILE_THEME_TRANSLATION[themeName]).toBeDefined();
		}
	});

	test("describes preset, custom tweakcn, and empty themes", () => {
		expect(describeProfileTheme(undefined)).toEqual({
			label: IThemes.FLOW_LIKE,
		});

		const ocean = describeProfileTheme(
			PROFILE_THEME_TRANSLATION[IThemes.OCEAN_BREEZE],
		);
		expect(ocean.label).toBe(IThemes.OCEAN_BREEZE);
		expect(ocean.primary).toBeTruthy();
		expect(ocean.background).toBeTruthy();

		const parsed = parseProfileTheme(
			":root { --background: #ffffff; --primary: #2563eb; --accent: #dbeafe; --foreground: #0f172a; }\n.dark { --background: #0f172a; --primary: #60a5fa; }",
			"Enterprise Blue",
		);
		const custom = describeProfileTheme(parsed, "dark");
		expect(custom.label).toBe("Enterprise Blue");
		expect(custom.background).toBe("#0f172a");
		expect(custom.primary).toBe("#60a5fa");
	});
});

describe("profile starter bot builders", () => {
	test("createBlankTemplateBot includes memory and profile_apps on server", () => {
		const bot = createBlankTemplateBot();
		expect(bot.id.length).toBeGreaterThan(5);
		expect(bot.location).toBe("server");
		expect(bot.capabilities).toContain("memory");
		expect(bot.capabilities).toContain("profile_apps");
		expect(bot.capabilities).not.toContain("flowpilot");
	});

	test("createTemplateBotFromPreset strips flowpilot and desktop-only server capabilities", () => {
		const preset = BOT_PRESETS[0];
		const bot = createTemplateBotFromPreset(preset, {
			name: "Preset Bot",
			description: "Helpful assistant",
			instructions: "Help the workspace team.",
		});
		expect(bot.preset_id).toBe(preset.id);
		expect(bot.name).toBe("Preset Bot");
		expect(bot.capabilities).toContain("memory");
		expect(bot.capabilities).toContain("profile_apps");
		expect(bot.capabilities).not.toContain("flowpilot");
		expect(bot.capabilities).not.toContain("computer_use");
	});
});
