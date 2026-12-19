import { useTranslation } from "@flow-like/locales";
import { desktopPlatform } from "../lib/platform";

export function useRevealLabel(): string {
	const { t } = useTranslation("common");
	const platform = desktopPlatform();
	if (platform === "macos") return t("showInFinder", "Show in Finder");
	if (platform === "windows") return t("showInExplorer", "Show in Explorer");
	return t("showInFolder", "Show in folder");
}
