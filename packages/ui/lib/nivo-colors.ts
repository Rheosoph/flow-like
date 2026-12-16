import {
	type OrdinalColorScaleConfig,
	getOrdinalColorScale,
} from "@nivo/colors";

function isAcceptedByNivo(config: OrdinalColorScaleConfig): boolean {
	try {
		getOrdinalColorScale(config, "id");
		return true;
	} catch {
		return false;
	}
}

function isCssColor(value: string): boolean {
	return typeof CSS !== "undefined" && CSS.supports("color", value);
}

/**
 * Nivo throws while rendering when a `colors` object names neither a known
 * scheme nor a datum path, and hand-written charts routinely send a colour
 * name or a per-series map instead. Returns a config Nivo accepts, or
 * `undefined` so the caller's themed palette applies.
 */
export function toOrdinalNivoColors(
	value: unknown,
): OrdinalColorScaleConfig | undefined {
	if (typeof value === "function") return value as OrdinalColorScaleConfig;
	if (typeof value === "string") {
		const scheme = { scheme: value } as OrdinalColorScaleConfig;
		if (isAcceptedByNivo(scheme)) return scheme;
		return isCssColor(value) ? value : undefined;
	}
	if (Array.isArray(value)) {
		const colors = value.filter(
			(color): color is string =>
				typeof color === "string" && color.trim().length > 0,
		);
		return colors.length > 0 ? colors : undefined;
	}
	if (
		value &&
		typeof value === "object" &&
		isAcceptedByNivo(value as OrdinalColorScaleConfig)
	) {
		return value as OrdinalColorScaleConfig;
	}
	return undefined;
}
