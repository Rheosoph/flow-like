"use client";

import { useTranslation } from "@flow-like/locales";
import { createId } from "@paralleldrive/cuid2";
import {
	Bot,
	Check,
	Cloud,
	Copy,
	Laptop,
	Pencil,
	Plus,
	Sparkles,
	Trash2,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import {
	type IDataSensitivity,
	parseDataClassification,
} from "../../lib/data-classification";
import type {
	IProfileApp,
	ITemplateBot,
} from "../../lib/schema/profile/profile";
import { cn } from "../../lib/utils";
import {
	type BotCapability,
	type BotLocation,
	FLOWPILOT_CAPABILITY,
	isBotCapabilityAvailable,
} from "../../state/backend-state/bot-state";
import { BotAvatar, BotCustomizer } from "../bots";
import {
	BOT_CAPABILITY_GROUPS,
	BOT_CAPABILITY_ICONS,
} from "../bots-tab/editor/bot-capability-groups";
import {
	useBotCapabilityCopy,
	useBotPresetTexts,
} from "../bots-tab/editor/bot-editor-copy";
import { BOT_PRESETS, type BotPreset } from "../bots-tab/editor/bot-presets";
import type { BotAppearance } from "../bots/types";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import { DataSensitivityFields } from "../ui/data-classification";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../ui/dialog";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../ui/select";
import { Switch } from "../ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "../ui/tabs";
import { Textarea } from "../ui/textarea";
import {
	MAX_TEMPLATE_BOTS,
	TEMPLATE_BOT_DESCRIPTION_MAX,
	TEMPLATE_BOT_INSTRUCTIONS_MAX,
	TEMPLATE_BOT_MAX_FALLBACKS,
	TEMPLATE_BOT_NAME_MAX,
	createBlankTemplateBot,
	createTemplateBotFromPreset,
	normalizeCapabilitiesForLocation,
	reconcileTemplateBots,
} from "./profile-template-bots-model";

type ModelPolicy = NonNullable<ITemplateBot["model"]>;

function parseFallbacks(value: string): string[] {
	return value
		.split(",")
		.map((item) => item.trim())
		.filter(Boolean);
}

/**
 * Admin editor for custom bots provisioned when a starter profile template is instantiated.
 */
export function ProfileTemplateBotsEditor({
	bots,
	templateApps,
	appNames,
	onChange,
}: Readonly<{
	bots: ITemplateBot[];
	templateApps: readonly IProfileApp[];
	appNames?: ReadonlyMap<string, string>;
	onChange: (bots: ITemplateBot[]) => void;
}>) {
	const { t } = useTranslation(["admin", "bots"]);
	const presetTexts = useBotPresetTexts();
	const capabilityCopy = useBotCapabilityCopy();
	const [editingBot, setEditingBot] = useState<ITemplateBot | null>(null);
	const [editingIndex, setEditingIndex] = useState<number | null>(null);

	const atLimit = bots.length >= MAX_TEMPLATE_BOTS;
	const appIdsInTemplate = useMemo(
		() => new Set(templateApps.map((app) => app.app_id)),
		[templateApps],
	);

	useEffect(() => {
		const reconciled = reconcileTemplateBots(bots, appIdsInTemplate);
		if (reconciled !== bots) onChange([...reconciled]);
	}, [bots, appIdsInTemplate, onChange]);

	const openBlank = () => {
		if (atLimit) return;
		setEditingBot(
			createBlankTemplateBot(
				t("profileTemplates.bots.blankName", "Workspace Assistant"),
			),
		);
		setEditingIndex(null);
	};

	const openPreset = (preset: BotPreset) => {
		if (atLimit) return;
		setEditingBot(createTemplateBotFromPreset(preset, presetTexts(preset)));
		setEditingIndex(null);
	};

	const openEdit = (bot: ITemplateBot, index: number) => {
		setEditingBot(structuredClone(bot));
		setEditingIndex(index);
	};

	const duplicateBot = (bot: ITemplateBot) => {
		if (atLimit) return;
		const copy: ITemplateBot = {
			...structuredClone(bot),
			id: createId(),
			name: t("profileTemplates.bots.copyName", "{{name}} copy", {
				name: bot.name,
			}).slice(0, TEMPLATE_BOT_NAME_MAX),
		};
		onChange([...bots, copy]);
	};

	const deleteBot = (index: number) => {
		onChange(bots.filter((_, position) => position !== index));
	};

	const saveEditingBot = (bot: ITemplateBot) => {
		const location = bot.location === "desktop" ? "desktop" : "server";
		const cleaned: ITemplateBot = {
			...bot,
			id: bot.id.trim() || createId(),
			name: bot.name.trim(),
			description: bot.description?.trim() || null,
			instructions: bot.instructions?.trim() || null,
			location,
			capabilities: normalizeCapabilitiesForLocation(
				bot.capabilities,
				location,
			),
			app_ids: bot.capabilities.includes("selected_apps")
				? bot.app_ids.filter((id) => appIdsInTemplate.has(id))
				: [],
		};
		if (!cleaned.name) return;

		if (editingIndex === null) {
			onChange([...bots, cleaned]);
		} else {
			onChange(
				bots.map((item, position) =>
					position === editingIndex ? cleaned : item,
				),
			);
		}
		setEditingBot(null);
		setEditingIndex(null);
	};

	const closeEditor = () => {
		setEditingBot(null);
		setEditingIndex(null);
	};

	return (
		<div className="space-y-6">
			<div className="flex flex-wrap items-center justify-between gap-3">
				<div>
					<h3 className="text-sm font-semibold">
						{t(
							"profileTemplates.bots.title",
							"Starter bots ({{count}}/{{max}})",
							{
								count: bots.length,
								max: MAX_TEMPLATE_BOTS,
							},
						)}
					</h3>
					<p className="text-xs text-muted-foreground">
						{t(
							"profileTemplates.bots.titleHint",
							"Created inside the user's new workspace profile and hidden from their other profiles automatically.",
						)}
					</p>
				</div>
				<Button type="button" size="sm" disabled={atLimit} onClick={openBlank}>
					<Plus className="mr-1.5 h-4 w-4" />
					{t("profileTemplates.bots.newBlank", "New blank bot")}
				</Button>
			</div>

			<div className="space-y-2">
				<span className="text-xs font-medium text-muted-foreground">
					{t("profileTemplates.bots.quickAdd", "Quick-add from preset")}
				</span>
				<div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
					{BOT_PRESETS.slice(0, 6).map((preset) => {
						const copy = presetTexts(preset);
						return (
							<button
								key={preset.id}
								type="button"
								disabled={atLimit}
								onClick={() => openPreset(preset)}
								className="flex items-center gap-3 rounded-xl border bg-card p-3 text-left transition-colors hover:border-primary/40 hover:bg-muted/30 disabled:cursor-not-allowed disabled:opacity-50"
							>
								<BotAvatar
									appearance={preset.appearance}
									size={40}
									label={copy.name}
								/>
								<div className="min-w-0 flex-1">
									<div className="flex items-center gap-1.5">
										<span className="truncate text-sm font-medium">
											{copy.name}
										</span>
										<Sparkles className="h-3 w-3 shrink-0 text-primary" />
									</div>
									<p className="line-clamp-1 text-xs text-muted-foreground">
										{copy.description}
									</p>
								</div>
							</button>
						);
					})}
				</div>
			</div>

			{bots.length === 0 ? (
				<div className="flex flex-col items-center justify-center gap-2 rounded-2xl border border-dashed p-8 text-center">
					<Bot className="h-8 w-8 text-muted-foreground/60" />
					<p className="text-sm font-medium">
						{t("profileTemplates.bots.empty", "No starter bots yet")}
					</p>
					<p className="max-w-md text-xs text-muted-foreground">
						{t(
							"profileTemplates.bots.emptyHint",
							"Add a blank bot or start from a preset above to give new users domain assistants tailored to this workspace.",
						)}
					</p>
				</div>
			) : (
				<div className="space-y-3">
					{bots.map((bot, index) => (
						<StarterBotRow
							key={bot.id}
							bot={bot}
							atLimit={atLimit}
							onEdit={() => openEdit(bot, index)}
							onDuplicate={() => duplicateBot(bot)}
							onDelete={() => deleteBot(index)}
						/>
					))}
				</div>
			)}

			{editingBot ? (
				<StarterBotEditorDialog
					bot={editingBot}
					isNew={editingIndex === null}
					templateApps={templateApps}
					appNames={appNames}
					capabilityCopy={capabilityCopy}
					groupLabels={{
						web: t("bots:editor.abilities.groups.web"),
						apps: t("bots:editor.abilities.groups.apps"),
						hands: t("bots:editor.abilities.groups.hands"),
						talk: t("bots:editor.abilities.groups.talk"),
						memory: t("bots:editor.abilities.groups.memory"),
						security: t("bots:editor.abilities.groups.security"),
					}}
					onClose={closeEditor}
					onSave={saveEditingBot}
				/>
			) : null}
		</div>
	);
}

function StarterBotRow({
	bot,
	atLimit,
	onEdit,
	onDuplicate,
	onDelete,
}: Readonly<{
	bot: ITemplateBot;
	atLimit: boolean;
	onEdit: () => void;
	onDuplicate: () => void;
	onDelete: () => void;
}>) {
	const { t } = useTranslation("admin");
	const location = bot.location === "desktop" ? "desktop" : "server";
	return (
		<div className="flex flex-wrap items-center justify-between gap-4 rounded-xl border bg-card p-4">
			<div className="flex min-w-0 flex-1 items-center gap-3">
				<BotAvatar
					appearance={
						(bot.appearance ?? { kind: "pip" }) as unknown as BotAppearance
					}
					size={48}
					label={bot.name}
				/>
				<div className="min-w-0 flex-1 space-y-1">
					<div className="flex flex-wrap items-center gap-2">
						<span className="truncate font-medium">{bot.name}</span>
						<Badge variant="outline" className="gap-1 text-[0.6875rem]">
							{location === "desktop" ? (
								<Laptop className="h-3 w-3" />
							) : (
								<Cloud className="h-3 w-3" />
							)}
							{location === "desktop"
								? t("profileTemplates.bots.locationDesktop", "Desktop")
								: t("profileTemplates.bots.locationServer", "Server")}
						</Badge>
						<span className="text-xs text-muted-foreground">
							{t(
								"profileTemplates.bots.capabilityCount",
								"{{count}} capabilities",
								{
									count: bot.capabilities.length,
									defaultValue_one: "{{count}} capability",
								},
							)}
						</span>
					</div>
					{bot.description ? (
						<p className="line-clamp-1 text-xs text-muted-foreground">
							{bot.description}
						</p>
					) : null}
				</div>
			</div>

			<div className="flex items-center gap-1.5">
				<Button
					type="button"
					variant="ghost"
					size="icon"
					title={t("profileTemplates.bots.editAction", "Edit starter bot")}
					aria-label={t("profileTemplates.bots.editNamed", "Edit {{name}}", {
						name: bot.name,
					})}
					onClick={onEdit}
				>
					<Pencil className="h-4 w-4" />
				</Button>
				<Button
					type="button"
					variant="ghost"
					size="icon"
					disabled={atLimit}
					title={t(
						"profileTemplates.bots.duplicateAction",
						"Duplicate starter bot",
					)}
					aria-label={t(
						"profileTemplates.bots.duplicateNamed",
						"Duplicate {{name}}",
						{ name: bot.name },
					)}
					onClick={onDuplicate}
				>
					<Copy className="h-4 w-4" />
				</Button>
				<Button
					type="button"
					variant="ghost"
					size="icon"
					title={t("profileTemplates.bots.removeAction", "Remove starter bot")}
					aria-label={t(
						"profileTemplates.bots.removeNamed",
						"Remove {{name}}",
						{ name: bot.name },
					)}
					onClick={onDelete}
				>
					<Trash2 className="h-4 w-4 text-destructive" />
				</Button>
			</div>
		</div>
	);
}

function StarterBotEditorDialog({
	bot,
	isNew,
	templateApps,
	appNames,
	capabilityCopy,
	groupLabels,
	onClose,
	onSave,
}: Readonly<{
	bot: ITemplateBot;
	isNew: boolean;
	templateApps: readonly IProfileApp[];
	appNames?: ReadonlyMap<string, string>;
	capabilityCopy: (capability: BotCapability) => {
		label: string;
		description: string;
	};
	groupLabels: Record<string, string>;
	onClose: () => void;
	onSave: (bot: ITemplateBot) => void;
}>) {
	const { t } = useTranslation("admin");
	const [draft, setDraft] = useState<ITemplateBot>(() => structuredClone(bot));
	const [fallbackText, setFallbackText] = useState(() =>
		(bot.model?.fallbacks ?? []).join(", "),
	);
	const [tab, setTab] = useState("identity");
	const location: "server" | "desktop" =
		draft.location === "desktop" ? "desktop" : "server";
	const trimmedName = draft.name.trim();
	const nameValid =
		trimmedName.length > 0 && trimmedName.length <= TEMPLATE_BOT_NAME_MAX;
	const fallbacksValid =
		parseFallbacks(fallbackText).length <= TEMPLATE_BOT_MAX_FALLBACKS;

	const update = (patch: Partial<ITemplateBot>) =>
		setDraft((current) => ({ ...current, ...patch }));

	const updateModel = (patch: Partial<ModelPolicy>) =>
		setDraft((current) => ({
			...current,
			model: {
				...(current.model ?? {}),
				primary: current.model?.primary ?? null,
				fallbacks: current.model?.fallbacks ?? [],
				...patch,
			},
		}));

	const toggleCapability = (capability: BotCapability) => {
		if (!isBotCapabilityAvailable(capability, location)) return;
		const active = draft.capabilities.includes(capability);
		const next = active
			? draft.capabilities.filter((item) => item !== capability)
			: [...draft.capabilities, capability];
		update({ capabilities: next });
	};

	const toggleAppId = (appId: string) => {
		const active = draft.app_ids.includes(appId);
		const next = active
			? draft.app_ids.filter((id) => id !== appId)
			: [...draft.app_ids, appId];
		update({ app_ids: next });
	};

	const sensitivityValue: IDataSensitivity = {
		classification: parseDataClassification(
			draft.classification?.classification,
		),
		pii: Boolean(draft.classification?.pii),
	};

	return (
		<Dialog open onOpenChange={(open) => !open && onClose()}>
			<DialogContent className="flex max-h-[90vh] max-w-4xl flex-col gap-4 overflow-hidden">
				<DialogHeader>
					<DialogTitle>
						{isNew
							? t("profileTemplates.bots.addTitle", "Add starter bot")
							: t("profileTemplates.bots.editTitle", "Edit {{name}}", {
									name:
										draft.name ||
										t("profileTemplates.bots.fallbackName", "starter bot"),
								})}
					</DialogTitle>
					<DialogDescription>
						{t(
							"profileTemplates.bots.dialogDescription",
							"Configure how this assistant looks and behaves when provisioned into a user's workspace.",
						)}
					</DialogDescription>
				</DialogHeader>

				<Tabs
					value={tab}
					onValueChange={setTab}
					className="flex min-h-0 flex-1 flex-col"
				>
					<TabsList className="grid w-full grid-cols-4">
						<TabsTrigger value="identity">
							{t("profileTemplates.bots.tabIdentity", "Identity & Look")}
						</TabsTrigger>
						<TabsTrigger value="instructions">
							{t("profileTemplates.bots.tabBrain", "Brain & Model")}
						</TabsTrigger>
						<TabsTrigger value="capabilities">
							{t("profileTemplates.bots.tabCapabilities", "Capabilities")}
						</TabsTrigger>
						<TabsTrigger value="safety">
							{t("profileTemplates.bots.tabSafety", "Hosting & Safety")}
						</TabsTrigger>
					</TabsList>

					<div className="mt-4 min-h-0 flex-1 overflow-y-auto pr-1">
						<TabsContent value="identity" className="mt-0 space-y-5">
							<div className="grid gap-4 sm:grid-cols-2">
								<div className="space-y-1.5">
									<Label htmlFor="starter-bot-name">
										{t("profileTemplates.bots.nameLabel", "Name *")}
									</Label>
									<Input
										id="starter-bot-name"
										maxLength={TEMPLATE_BOT_NAME_MAX}
										value={draft.name}
										aria-invalid={!nameValid}
										onChange={(event) => update({ name: event.target.value })}
									/>
								</div>
								<div className="space-y-1.5">
									<Label htmlFor="starter-bot-description">
										{t("profileTemplates.bots.descriptionLabel", "Description")}
									</Label>
									<Input
										id="starter-bot-description"
										maxLength={TEMPLATE_BOT_DESCRIPTION_MAX}
										placeholder={t(
											"profileTemplates.bots.descriptionPlaceholder",
											"Shown in the bot picker and workspace dock",
										)}
										value={draft.description ?? ""}
										onChange={(event) =>
											update({ description: event.target.value || null })
										}
									/>
								</div>
							</div>
							<BotCustomizer
								value={
									(draft.appearance ?? {
										kind: "pip",
									}) as unknown as BotAppearance
								}
								onChange={(appearance) =>
									update({
										appearance: appearance as unknown as Record<
											string,
											unknown
										>,
									})
								}
							/>
						</TabsContent>

						<TabsContent value="instructions" className="mt-0 space-y-5">
							<div className="space-y-1.5">
								<Label htmlFor="starter-bot-instructions">
									{t("profileTemplates.bots.instructionsLabel", "Instructions")}
								</Label>
								<Textarea
									id="starter-bot-instructions"
									rows={7}
									maxLength={TEMPLATE_BOT_INSTRUCTIONS_MAX}
									placeholder={t(
										"profileTemplates.bots.instructionsPlaceholder",
										"System instructions that define this bot's role and workflow…",
									)}
									value={draft.instructions ?? ""}
									onChange={(event) =>
										update({ instructions: event.target.value || null })
									}
								/>
							</div>

							<div className="grid gap-4 sm:grid-cols-2">
								<div className="space-y-1.5">
									<Label htmlFor="starter-bot-primary-model">
										{t(
											"profileTemplates.bots.primaryModelLabel",
											"Primary model bit ID (optional)",
										)}
									</Label>
									<Input
										id="starter-bot-primary-model"
										placeholder={t(
											"profileTemplates.bots.primaryModelPlaceholder",
											"Leave blank for automatic model choice",
										)}
										value={draft.model?.primary ?? ""}
										onChange={(event) =>
											updateModel({
												primary: event.target.value.trim() || null,
											})
										}
									/>
								</div>
								<div className="space-y-1.5">
									<Label htmlFor="starter-bot-fallbacks">
										{t(
											"profileTemplates.bots.fallbacksLabel",
											"Fallback model bit IDs (comma-separated, up to {{max}})",
											{ max: TEMPLATE_BOT_MAX_FALLBACKS },
										)}
									</Label>
									<Input
										id="starter-bot-fallbacks"
										placeholder="hub:model-a, hub:model-b"
										value={fallbackText}
										aria-invalid={!fallbacksValid}
										onChange={(event) => {
											setFallbackText(event.target.value);
											updateModel({
												fallbacks: parseFallbacks(event.target.value),
											});
										}}
									/>
									{fallbacksValid ? null : (
										<p className="text-xs text-destructive">
											{t(
												"profileTemplates.bots.fallbacksTooMany",
												"Use at most {{max}} fallback models.",
												{ max: TEMPLATE_BOT_MAX_FALLBACKS },
											)}
										</p>
									)}
								</div>
							</div>
						</TabsContent>

						<TabsContent value="capabilities" className="mt-0 space-y-5">
							{BOT_CAPABILITY_GROUPS.map((group) => {
								const capabilities = group.capabilities.filter(
									(cap) => cap !== FLOWPILOT_CAPABILITY,
								);
								if (capabilities.length === 0) return null;
								return (
									<div key={group.id} className="space-y-2">
										<h4 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
											{groupLabels[group.id] ?? group.id}
										</h4>
										<div className="grid gap-2 sm:grid-cols-2">
											{capabilities.map((capability) => {
												const available = isBotCapabilityAvailable(
													capability,
													location,
												);
												const enabled =
													available && draft.capabilities.includes(capability);
												const copy = capabilityCopy(capability);
												const Icon = BOT_CAPABILITY_ICONS[capability];
												return (
													<button
														key={capability}
														type="button"
														disabled={!available}
														aria-pressed={enabled}
														onClick={() => toggleCapability(capability)}
														className={cn(
															"flex items-start gap-3 rounded-xl border p-3 text-left transition-colors",
															enabled
																? "border-primary/50 bg-primary/5"
																: "bg-card hover:bg-muted/30",
															!available && "cursor-not-allowed opacity-50",
														)}
													>
														<Icon className="mt-0.5 h-4 w-4 shrink-0 text-primary" />
														<div className="min-w-0 flex-1 space-y-0.5">
															<div className="flex items-center justify-between gap-2">
																<span className="text-xs font-medium">
																	{copy.label}
																</span>
																{!available ? (
																	<Badge
																		variant="outline"
																		className="text-[0.625rem]"
																	>
																		{t(
																			"profileTemplates.bots.desktopOnly",
																			"Desktop only",
																		)}
																	</Badge>
																) : enabled ? (
																	<Check className="h-3.5 w-3.5 text-primary" />
																) : null}
															</div>
															<p className="line-clamp-2 text-[0.6875rem] text-muted-foreground">
																{copy.description}
															</p>
														</div>
													</button>
												);
											})}
										</div>
									</div>
								);
							})}

							{draft.capabilities.includes("selected_apps") && (
								<div className="space-y-2 rounded-xl border bg-muted/20 p-4">
									<div className="text-sm font-medium">
										{t(
											"profileTemplates.bots.allowedApps",
											"Allowed template apps",
										)}
									</div>
									{templateApps.length === 0 ? (
										<p className="text-xs text-muted-foreground">
											{t(
												"profileTemplates.bots.allowedAppsEmpty",
												"No apps linked to this template yet. Add apps under the Apps tab first.",
											)}
										</p>
									) : (
										<div className="grid gap-2 sm:grid-cols-2">
											{templateApps.map((app) => {
												const selected = draft.app_ids.includes(app.app_id);
												return (
													<label
														key={app.app_id}
														className="flex cursor-pointer items-center gap-2 rounded-lg border bg-background px-3 py-2 text-xs"
													>
														<input
															type="checkbox"
															checked={selected}
															onChange={() => toggleAppId(app.app_id)}
														/>
														<span className="truncate font-medium">
															{appNames?.get(app.app_id) ?? app.app_id}
														</span>
													</label>
												);
											})}
										</div>
									)}
								</div>
							)}
						</TabsContent>

						<TabsContent value="safety" className="mt-0 space-y-5">
							<div className="space-y-1.5">
								<Label htmlFor="starter-bot-location">
									{t("profileTemplates.bots.hostLabel", "Execution host")}
								</Label>
								<Select
									value={location}
									onValueChange={(value: BotLocation) => {
										const nextLoc = value === "desktop" ? "desktop" : "server";
										update({
											location: nextLoc,
											capabilities: normalizeCapabilitiesForLocation(
												draft.capabilities,
												nextLoc,
											),
										});
									}}
								>
									<SelectTrigger id="starter-bot-location" className="w-64">
										<SelectValue />
									</SelectTrigger>
									<SelectContent>
										<SelectItem value="server">
											{t(
												"profileTemplates.bots.hostServer",
												"Server (Web & Desktop)",
											)}
										</SelectItem>
										<SelectItem value="desktop">
											{t(
												"profileTemplates.bots.hostDesktop",
												"Desktop (runs locally on user device)",
											)}
										</SelectItem>
									</SelectContent>
								</Select>
								<p className="text-xs text-muted-foreground">
									{t(
										"profileTemplates.bots.hostHint",
										"Server bots work immediately on Web and Desktop. Desktop bots can access local screen, browser, and encryption tools.",
									)}
								</p>
							</div>

							<div className="flex items-center justify-between gap-4 rounded-xl border p-4">
								<div className="space-y-0.5">
									<Label htmlFor="starter-bot-invite">
										{t(
											"profileTemplates.bots.inviteLabel",
											"Allow app teammates to invite",
										)}
									</Label>
									<p className="text-xs text-muted-foreground">
										{t(
											"profileTemplates.bots.inviteHint",
											"People who share an app with the user can discover and invite this bot into rooms.",
										)}
									</p>
								</div>
								<Switch
									id="starter-bot-invite"
									checked={draft.others_can_invite ?? true}
									onCheckedChange={(checked) =>
										update({ others_can_invite: checked })
									}
								/>
							</div>

							<DataSensitivityFields
								value={sensitivityValue}
								onChange={(next) =>
									update({
										classification:
											next.classification || next.pii
												? {
														classification: next.classification,
														pii: Boolean(next.pii),
													}
												: null,
									})
								}
							/>
						</TabsContent>
					</div>
				</Tabs>

				<DialogFooter>
					<Button type="button" variant="outline" onClick={onClose}>
						{t("profileTemplates.bots.cancel", "Cancel")}
					</Button>
					<Button
						type="button"
						disabled={!nameValid || !fallbacksValid}
						onClick={() => onSave(draft)}
					>
						{isNew
							? t("profileTemplates.bots.addTitle", "Add starter bot")
							: t("profileTemplates.bots.save", "Save starter bot")}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
