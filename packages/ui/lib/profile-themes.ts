import { IThemes } from "../types";
import type { ITheme } from "./theme";
import FLOW_LIKE_THEME from "./theme/flow-like-theme.json";
import AMBER_MINIMAL from "./themes/amber-minimal.json";
import AMETHYST_HAZE from "./themes/amethyst-haze.json";
import BOLD_TECH from "./themes/bold-tech.json";
import BUBBLEGUM from "./themes/bubblegum.json";
import CAFFEINE from "./themes/caffeine.json";
import CANDYLAND from "./themes/candyland.json";
import CATPPUCCIN from "./themes/catppuccin.json";
import CLAYMORPHISM from "./themes/claymorphism.json";
import CLEAN_SLATE from "./themes/clean-slate.json";
import COSMIC_NIGHT from "./themes/cosmic-night.json";
import CYBERPUNK from "./themes/cyber-punk.json";
import DOOM_64 from "./themes/doom.json";
import GRAPHITE from "./themes/graphite.json";
import KODAMA_GROVE from "./themes/kodama-grove.json";
import ELEGANT_LUXURY from "./themes/luxury.json";
import MIDNIGHT_BLOOM from "./themes/midnight-bloom.json";
import MOCHA_MOUSSE from "./themes/mocha-mousse.json";
import MODERN_MINIMAL from "./themes/modern-minimal.json";
import MONO from "./themes/mono.json";
import NATURE from "./themes/nature.json";
import NEO_BRUTALISM from "./themes/neo-brutalism.json";
import NORTHERN_LIGHTS from "./themes/northern-lights.json";
import NOTEBOOK from "./themes/notebook.json";
import OCEAN_BREEZE from "./themes/ocean-breeze.json";
import PASTEL_DREAMS from "./themes/pastel-dreams.json";
import PERPETUITY from "./themes/perpetuity.json";
import QUANTUM_ROSE from "./themes/quantum-rose.json";
import RETRO_ARCADE from "./themes/retro-arcade.json";
import SOFT_POP from "./themes/soft-pop.json";
import SOLAR_DUSK from "./themes/solar-dusk.json";
import STARRY_NIGHT from "./themes/starry-night.json";
import SUNSET_HORIZON from "./themes/sunset-horizon.json";
import TANGERINE from "./themes/tangerine.json";
import VINTAGE_PAPER from "./themes/vintage-paper.json";
import VIOLET_BLOOM from "./themes/violet-bloom.json";

export const PROFILE_THEME_TRANSLATION: Record<IThemes, ITheme | undefined> = {
	[IThemes.FLOW_LIKE]: undefined,
	[IThemes.AMBER_MINIMAL]: AMBER_MINIMAL as ITheme,
	[IThemes.AMETHYST_HAZE]: AMETHYST_HAZE as ITheme,
	[IThemes.BOLD_TECH]: BOLD_TECH as ITheme,
	[IThemes.BUBBLEGUM]: BUBBLEGUM as ITheme,
	[IThemes.CAFFEINE]: CAFFEINE as ITheme,
	[IThemes.CANDYLAND]: CANDYLAND as ITheme,
	[IThemes.CATPPUCCIN]: CATPPUCCIN as ITheme,
	[IThemes.CLAYMORPHISM]: CLAYMORPHISM as ITheme,
	[IThemes.CLEAN_SLATE]: CLEAN_SLATE as ITheme,
	[IThemes.COSMIC_NIGHT]: COSMIC_NIGHT as ITheme,
	[IThemes.CYBERPUNK]: CYBERPUNK as ITheme,
	[IThemes.DOOM_64]: DOOM_64 as ITheme,
	[IThemes.ELEGANT_LUXURY]: ELEGANT_LUXURY as ITheme,
	[IThemes.GRAPHITE]: GRAPHITE as ITheme,
	[IThemes.KODAMA_GROVE]: KODAMA_GROVE as ITheme,
	[IThemes.MIDNIGHT_BLOOM]: MIDNIGHT_BLOOM as ITheme,
	[IThemes.MOCHA_MOUSSE]: MOCHA_MOUSSE as ITheme,
	[IThemes.MODERN_MINIMAL]: MODERN_MINIMAL as ITheme,
	[IThemes.MONO]: MONO as ITheme,
	[IThemes.NATURE]: NATURE as ITheme,
	[IThemes.NEO_BRUTALISM]: NEO_BRUTALISM as ITheme,
	[IThemes.NORTHERN_LIGHTS]: NORTHERN_LIGHTS as ITheme,
	[IThemes.NOTEBOOK]: NOTEBOOK as ITheme,
	[IThemes.OCEAN_BREEZE]: OCEAN_BREEZE as ITheme,
	[IThemes.PASTEL_DREAMS]: PASTEL_DREAMS as ITheme,
	[IThemes.PERPETUITY]: PERPETUITY as ITheme,
	[IThemes.QUANTUM_ROSE]: QUANTUM_ROSE as ITheme,
	[IThemes.RETRO_ARCADE]: RETRO_ARCADE as ITheme,
	[IThemes.SOLAR_DUSK]: SOLAR_DUSK as ITheme,
	[IThemes.STARRY_NIGHT]: STARRY_NIGHT as ITheme,
	[IThemes.SUNSET_HORIZON]: SUNSET_HORIZON as ITheme,
	[IThemes.VINTAGE_PAPER]: VINTAGE_PAPER as ITheme,
	[IThemes.VIOLET_BLOOM]: VIOLET_BLOOM as ITheme,
	[IThemes.SOFT_POP]: SOFT_POP as ITheme,
	[IThemes.TANGERINE]: TANGERINE as ITheme,
};

export interface ProfileThemePreset {
	id?: string;
	light?: Record<string, string>;
	dark?: Record<string, string>;
}

export interface ProfileThemeSwatches {
	label: string;
	background?: string;
	primary?: string;
	accent?: string;
	foreground?: string;
}

/** Extract display metadata and color swatches from a stored profile theme object. */
export function describeProfileTheme(
	theme: unknown,
	mode: "light" | "dark" = "light",
): ProfileThemeSwatches {
	if (!theme || typeof theme !== "object") {
		return { label: IThemes.FLOW_LIKE };
	}
	const record = theme as ProfileThemePreset;
	const tokens =
		(mode === "dark" ? record.dark : record.light) ??
		record.light ??
		record.dark;
	return {
		label:
			typeof record.id === "string" && record.id.trim()
				? record.id.trim()
				: IThemes.FLOW_LIKE,
		background: tokens?.background,
		primary: tokens?.primary,
		accent: tokens?.accent ?? tokens?.secondary,
		foreground: tokens?.foreground,
	};
}

/** Returns a human-readable theme label, defaulting to the Flow Like theme name. */
export function getProfileThemeLabel(theme?: { id?: string } | null): string {
	const id = theme?.id?.trim();
	return id || IThemes.FLOW_LIKE;
}

/** Extracts representative light-mode swatch colors for theme previews. */
export function getProfileThemeSwatches(theme?: ITheme | null): string[] {
	const fallback = (FLOW_LIKE_THEME as ITheme).light;
	const colors = theme?.light ?? fallback;
	return [
		colors.background ?? fallback.background,
		colors.primary ?? fallback.primary,
		colors.secondary ?? fallback.secondary,
		colors.accent ?? fallback.accent,
	].filter(
		(value): value is string => typeof value === "string" && value.length > 0,
	);
}
