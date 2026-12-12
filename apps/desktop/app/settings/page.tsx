"use client";

import {
	Card,
	CardDescription,
	CardHeader,
	CardTitle,
	DeveloperModeCard,
	useDeveloperMode,
} from "@flow-like/flow-like-ui";
import { BoardRendererCard } from "@flow-like/flow-like-ui/components/settings/board-renderer-card";
import { useTranslation } from "@flow-like/locales";
import {
	BarChart3,
	Bell,
	Brain,
	ChevronRight,
	Cpu,
	ExternalLink,
	Globe,
	HardDrive,
	type LucideIcon,
	Plug,
	Radio,
	Scroll,
	Server,
	ShieldCheck,
	Smartphone,
	User,
	Zap,
} from "lucide-react";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import {
	getBackgroundHostingPlatform,
	isMobileDevice,
} from "../../lib/platform";

interface SettingsCard {
	title: string;
	description: string;
	href: string;
	icon: LucideIcon;
	external?: boolean;
	devOnly?: boolean;
	desktopOnly?: boolean;
	requiresBackgroundHosting?: boolean;
}

interface SettingsSection {
	label: string;
	cards: SettingsCard[];
}

/** Labels are built per render so a language switch relabels the menu. */
function buildSettingsSections(
	t: (key: string, defaultValue: string) => string,
): SettingsSection[] {
	return [
		{
			label: t("hostingAndDevices", "Hosting & devices"),
			cards: [
				{
					title: t("backgroundHosting", "Background hosting"),
					description: t(
						"backgroundHostingSettingsDescription",
						"Keep bots and Events running on this device",
					),
					href: "/settings/hosting",
					icon: Radio,
					requiresBackgroundHosting: true,
				},
				{
					title: t("devices", "Devices"),
					description: t(
						"devicesSettingsDescription",
						"Manage your device fleet, deployments, health, and certificates",
					),
					href: "/settings/devices",
					icon: Server,
				},
			],
		},
		{
			label: t("personalization", "Personalization"),
			cards: [
				{
					title: t("nativeWidgets", "Native widgets"),
					description: t(
						"nativeWidgetsDescription",
						"Data charts and app pages on your Home Screen",
					),
					href: "/settings/widgets",
					icon: Smartphone,
				},
				{
					title: t("profile", "Profile"),
					description: t(
						"nameAvatarInterestsAndTheme",
						"Name, avatar, interests, and theme",
					),
					href: "/settings/profiles",
					icon: User,
				},
				{
					title: t("notifications", "Notifications"),
					description: t(
						"mobilePushStatusAndDeviceRegistration",
						"Mobile push status and device registration",
					),
					href: "/settings/notifications",
					icon: Bell,
				},
			],
		},
		{
			label: t("aiAmpModels", "AI & Models"),
			cards: [
				{
					title: t("aiModels", "AI Models"),
					description: t(
						"browseDownloadAndManageLlmModels",
						"Browse, download, and manage LLM models",
					),
					href: "/settings/ai",
					icon: Brain,
				},
			],
		},
		{
			label: t("extensionsAmpIntegrations", "Extensions & Integrations"),
			cards: [
				{
					title: t("automation", "Automation"),
					description: t(
						"automationSettingsDescription",
						"Browsers for browser flows and Chrome for Testing",
					),
					href: "/settings/automation",
					icon: Globe,
					desktopOnly: true,
				},
				{
					title: t("settings:mcpTitle", "Local MCP server"),
					description: t(
						"settings:mcpSettingsDescription",
						"Let coding agents build and manage Flow-Like on this computer",
					),
					href: "/settings/mcp",
					icon: Plug,
					desktopOnly: true,
				},
				{
					title: t("sinksAmpTriggers", "Sinks & Triggers"),
					description: t(
						"manageActiveEventTriggersLikeWebhooksCronJobsAndMore",
						"Manage active event triggers like webhooks, cron jobs, and more",
					),
					href: "/settings/sinks",
					icon: Zap,
					devOnly: true,
				},
			],
		},
		{
			label: t("system", "System"),
			cards: [
				{
					title: t("localStorage", "Local Storage"),
					description: t(
						"seeWhatStudioStoresAndCleanUpLocalFiles",
						"See what Studio stores and clean up local files",
					),
					href: "/settings/storage",
					icon: HardDrive,
				},
				{
					title: t("systemInfo", "System Info"),
					description: t("cpuRamAndVramDetails", "CPU, RAM, and VRAM details"),
					href: "/settings/system",
					icon: Cpu,
				},
				{
					title: t("boardStatistics", "Board Statistics"),
					description: t(
						"nodeUsageCategoryDistributionAndBoardAnalytics",
						"Node usage, category distribution, and board analytics",
					),
					href: "/settings/statistics",
					icon: BarChart3,
					devOnly: true,
				},
				{
					title: t("privacyAmpTelemetry", "Privacy & Telemetry"),
					description: t(
						"controlAnonymousUsageTelemetryAndYourInstallId",
						"Control anonymous usage telemetry and your install id",
					),
					href: "/settings/privacy",
					icon: ShieldCheck,
				},
				{
					title: t("thirdpartyLicenses", "Third-Party Licenses"),
					description: t(
						"sbomAndOpensourceLibrariesUsedInFlowlike",
						"SBOM and open-source libraries used in Flow-Like",
					),
					href: "https://flow-like.com/thirdparty",
					icon: Scroll,
					external: true,
				},
			],
		},
	];
}

function SettingsCardItem({ card }: Readonly<{ card: SettingsCard }>) {
	const Icon = card.icon;
	const content = (
		<Card className="transition-colors hover:bg-accent/50">
			<CardHeader className="flex flex-row items-center gap-4 space-y-0">
				<div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-md bg-primary/10 text-primary">
					<Icon className="h-5 w-5" />
				</div>
				<div className="flex-1 min-w-0">
					<CardTitle className="text-base">{card.title}</CardTitle>
					<CardDescription className="text-sm line-clamp-1">
						{card.description}
					</CardDescription>
				</div>
				{card.external ? (
					<ExternalLink className="h-4 w-4 shrink-0 text-muted-foreground opacity-100 transition-opacity md:opacity-0 md:group-hover:opacity-100" />
				) : (
					<ChevronRight className="h-4 w-4 shrink-0 text-muted-foreground opacity-100 transition-opacity md:opacity-0 md:group-hover:opacity-100" />
				)}
			</CardHeader>
		</Card>
	);

	if (card.external) {
		return (
			<a href={card.href} target="_blank" rel="noreferrer" className="group">
				{content}
			</a>
		);
	}

	return (
		<Link href={card.href} className="group">
			{content}
		</Link>
	);
}

export default function SettingsPage() {
	const { t } = useTranslation("common");
	const { developerMode } = useDeveloperMode();
	const [mobile, setMobile] = useState(false);
	const [hostingAvailable, setHostingAvailable] = useState(false);

	useEffect(() => {
		setMobile(isMobileDevice());
		setHostingAvailable(getBackgroundHostingPlatform() !== null);
	}, []);

	const sections = useMemo(
		() =>
			buildSettingsSections(t)
				.map((section) => ({
					...section,
					cards: section.cards.filter(
						(card) =>
							(developerMode || !card.devOnly) &&
							!(mobile && card.desktopOnly) &&
							(hostingAvailable || !card.requiresBackgroundHosting),
					),
				}))
				.filter((section) => section.cards.length > 0),
		[developerMode, mobile, hostingAvailable, t],
	);

	return (
		<div className="h-full flex flex-col max-h-full overflow-auto min-h-0">
			<div className="container mx-auto px-2 pb-4 flex flex-col gap-8">
				<div className="flex flex-col gap-1 pt-2">
					<h1 className="text-3xl font-bold tracking-tight">
						{t("settings", "Settings")}
					</h1>
					<p className="text-muted-foreground">
						{t(
							"manageYourPreferencesModelsAndIntegrations",
							"Manage your preferences, models, and integrations",
						)}
					</p>
				</div>
				{sections.map((section) => (
					<div key={section.label} className="flex flex-col gap-3">
						<h2 className="text-sm font-medium text-muted-foreground uppercase tracking-wider">
							{section.label}
						</h2>
						<div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
							{section.cards.map((card) => (
								<SettingsCardItem key={card.href} card={card} />
							))}
						</div>
					</div>
				))}
				<BoardRendererCard />
				<div className="flex flex-col gap-3">
					<h2 className="text-sm font-medium text-muted-foreground uppercase tracking-wider">
						{t("developer", "Developer")}
					</h2>
					<DeveloperModeCard />
				</div>
			</div>
		</div>
	);
}
