"use client";

import { useTranslation } from "@flow-like/locales";
import { RotateCcw, Upload } from "lucide-react";
import { useEffect, useId, useState } from "react";
import {
	PROFILE_THEME_TRANSLATION,
	type ProfileThemePreset,
	describeProfileTheme,
} from "../../lib/profile-themes";
import { IThemes } from "../../types";
import {
	parseProfileTheme,
	profileThemeCss,
	themeSelection,
} from "../settings/profile/profile-theme";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../ui/select";
import { Textarea } from "../ui/textarea";

function ThemeSwatchStrip({
	theme,
	mode,
	label,
}: Readonly<{
	theme: unknown;
	mode: "light" | "dark";
	label: string;
}>) {
	const { t } = useTranslation("admin");
	const swatches = describeProfileTheme(theme, mode);
	const colors = (
		[
			["background", swatches.background],
			["primary", swatches.primary],
			["accent", swatches.accent],
			["foreground", swatches.foreground],
		] as const
	).filter(([, color]) => Boolean(color));

	return (
		<div className="flex items-center gap-2 rounded-lg border bg-background px-2.5 py-1.5 text-xs">
			<span className="text-muted-foreground">{label}</span>
			{colors.length > 0 ? (
				<div className="flex items-center gap-1" aria-hidden>
					{colors.map(([role, color]) => (
						<span
							key={`${mode}-${role}`}
							className="size-3.5 rounded-full border border-border/70"
							style={{ backgroundColor: color }}
						/>
					))}
				</div>
			) : (
				<span className="text-muted-foreground">
					{t("profileTemplates.theme.default", "Default")}
				</span>
			)}
		</div>
	);
}

/**
 * Admin theme selector and tweakcn CSS importer for a starter profile template.
 */
export function ProfileTemplateThemeEditor({
	theme,
	onChange,
}: Readonly<{
	theme: unknown;
	onChange: (theme: unknown) => void;
}>) {
	const { t } = useTranslation("admin");
	const id = useId();
	const currentSelection = themeSelection(
		theme as { id?: string } | null | undefined,
	);
	const [selectedTheme, setSelectedTheme] = useState<string>(currentSelection);
	const [customName, setCustomName] = useState<string>(() => {
		if (
			currentSelection === "CUSTOM" &&
			theme &&
			typeof theme === "object" &&
			typeof (theme as ProfileThemePreset).id === "string"
		) {
			return (theme as ProfileThemePreset).id ?? "";
		}
		return "";
	});
	const [customCss, setCustomCss] = useState<string>(() =>
		currentSelection === "CUSTOM"
			? profileThemeCss(theme as ProfileThemePreset | null | undefined)
			: "",
	);
	const [importError, setImportError] = useState<string | null>(null);

	useEffect(() => {
		const nextSelection = themeSelection(
			theme as { id?: string } | null | undefined,
		);
		setSelectedTheme(nextSelection);
		if (nextSelection === "CUSTOM") {
			const record = theme as ProfileThemePreset | null | undefined;
			if (typeof record?.id === "string") {
				setCustomName(record.id);
			}
			const css = profileThemeCss(
				theme as ProfileThemePreset | null | undefined,
			);
			if (css) {
				setCustomCss(css);
			}
		}
	}, [theme]);

	const activeLabel = describeProfileTheme(theme).label;

	const handleSelectChange = (value: string) => {
		setSelectedTheme(value);
		setImportError(null);
		if (value === "CUSTOM") {
			if (!customCss && theme) {
				setCustomCss(
					profileThemeCss(theme as ProfileThemePreset | null | undefined),
				);
			}
			return;
		}
		const preset = PROFILE_THEME_TRANSLATION[value as IThemes];
		onChange(preset ? structuredClone(preset) : undefined);
	};

	const handleApplyCustom = () => {
		try {
			const parsed = parseProfileTheme(
				customCss,
				customName.trim() ||
					t("profileTemplates.theme.customFallbackName", "Custom theme"),
			);
			setImportError(null);
			onChange(parsed);
		} catch (error) {
			setImportError(
				error instanceof Error
					? error.message
					: t(
							"profileTemplates.theme.parseFailed",
							"Could not parse theme CSS.",
						),
			);
		}
	};

	const handleReset = () => {
		setSelectedTheme(IThemes.FLOW_LIKE);
		setImportError(null);
		onChange(undefined);
	};

	return (
		<div className="space-y-4">
			<div className="flex flex-wrap items-end justify-between gap-3">
				<div className="min-w-60 flex-1 space-y-2">
					<Label htmlFor={`${id}-select`}>
						{t("profileTemplates.theme.presetLabel", "Theme preset")}
					</Label>
					<Select value={selectedTheme} onValueChange={handleSelectChange}>
						<SelectTrigger id={`${id}-select`}>
							<SelectValue
								placeholder={t(
									"profileTemplates.theme.selectPlaceholder",
									"Select theme",
								)}
							/>
						</SelectTrigger>
						<SelectContent className="max-h-72">
							{Object.values(IThemes).map((value) => {
								const preset = PROFILE_THEME_TRANSLATION[value];
								const swatches = describeProfileTheme(preset);
								return (
									<SelectItem key={value} value={value}>
										<span className="flex items-center gap-2">
											{swatches.primary ? (
												<span
													aria-hidden
													className="inline-block size-3 rounded-full border border-border/70"
													style={{ backgroundColor: swatches.primary }}
												/>
											) : null}
											<span>{value}</span>
										</span>
									</SelectItem>
								);
							})}
							<SelectItem value="CUSTOM">
								{selectedTheme === "CUSTOM" && customName.trim()
									? t(
											"profileTemplates.theme.customNamed",
											"{{name}} (Custom CSS)",
											{
												name: customName.trim(),
											},
										)
									: t(
											"profileTemplates.theme.customImport",
											"Custom (import tweakcn CSS)",
										)}
							</SelectItem>
						</SelectContent>
					</Select>
				</div>
				{theme != null && (
					<Button
						type="button"
						variant="outline"
						size="sm"
						onClick={handleReset}
					>
						<RotateCcw className="mr-1.5 h-3.5 w-3.5" />
						{t("profileTemplates.theme.reset", "Reset to default")}
					</Button>
				)}
			</div>

			<div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border bg-muted/20 p-3">
				<div className="text-xs">
					<span className="font-medium text-foreground">{activeLabel}</span>
					<p className="text-muted-foreground">
						{t(
							"profileTemplates.theme.appliedHint",
							"Applied automatically when a user creates a workspace from this template.",
						)}
					</p>
				</div>
				<div className="flex flex-wrap gap-2">
					<ThemeSwatchStrip
						theme={theme}
						mode="light"
						label={t("profileTemplates.theme.light", "Light")}
					/>
					<ThemeSwatchStrip
						theme={theme}
						mode="dark"
						label={t("profileTemplates.theme.dark", "Dark")}
					/>
				</div>
			</div>

			{selectedTheme === "CUSTOM" && (
				<div className="space-y-3 rounded-xl border bg-muted/20 p-4">
					<div className="space-y-1.5">
						<Label htmlFor={`${id}-name`}>
							{t("profileTemplates.theme.customNameLabel", "Custom theme name")}
						</Label>
						<Input
							id={`${id}-name`}
							placeholder="Acme Dark Slate"
							value={customName}
							maxLength={80}
							onChange={(event) => setCustomName(event.target.value)}
						/>
					</div>
					<div className="space-y-1.5">
						<Label htmlFor={`${id}-css`}>
							{t("profileTemplates.theme.cssLabel", "Theme CSS")}
						</Label>
						<Textarea
							id={`${id}-css`}
							className="font-mono text-xs"
							rows={8}
							placeholder={
								":root {\n  --background: ...;\n  --primary: ...;\n}\n\n.dark {\n  --background: ...;\n}"
							}
							value={customCss}
							onChange={(event) => setCustomCss(event.target.value)}
						/>
						<p className="text-xs text-muted-foreground">
							{t(
								"profileTemplates.theme.cssHint",
								"Paste a tweakcn CSS export with both :root and .dark variable blocks.",
							)}
						</p>
					</div>
					{importError && (
						<p role="alert" className="text-sm text-destructive">
							{importError}
						</p>
					)}
					<div className="flex justify-end">
						<Button type="button" variant="outline" onClick={handleApplyCustom}>
							<Upload className="mr-1.5 h-4 w-4" />
							{t("profileTemplates.theme.applyCustom", "Apply custom theme")}
						</Button>
					</div>
				</div>
			)}
		</div>
	);
}
