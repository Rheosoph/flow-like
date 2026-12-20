"use client";

import { useTranslation } from "@flow-like/locales";
import {
	BarChart3,
	BellIcon,
	BookOpen,
	Bug,
	Code2,
	CompassIcon,
	CreditCard,
	ExternalLink,
	FileText,
	Globe,
	GraduationCap,
	KeyIcon,
	LayoutDashboard,
	Loader2,
	LogInIcon,
	LogOut,
	Moon,
	Server,
	SettingsIcon,
	Sparkles,
	UserRound,
	ZapIcon,
} from "lucide-react";
import { useTheme } from "next-themes";
import Link from "next/link";
import type { ReactNode } from "react";
import { useDeveloperMode } from "../../hooks/use-developer-mode";
import { useHub } from "../../hooks/use-hub";
import { guideWelcomeHref } from "../../lib/guide/guide-tours";
import { cn } from "../../lib/utils";
import { useLanguagePicker } from "../language-switcher";
import { useFlowLikeLegalLinks } from "../legal/legal-links";
import {
	DropdownMenu,
	DropdownMenuCheckboxItem,
	DropdownMenuContent,
	DropdownMenuGroup,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuRadioGroup,
	DropdownMenuRadioItem,
	DropdownMenuSeparator,
	DropdownMenuSub,
	DropdownMenuSubContent,
	DropdownMenuSubTrigger,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { SidebarMenuButton } from "../ui/sidebar";
import { Switch } from "../ui/switch";
import { AccountAvailabilityMenu } from "./account-availability-menu";
import {
	AccountAvatar,
	DOCS_URL,
	THEMES,
	TriggerFace,
	joinDot,
	usePlanName,
} from "./account-menu-parts";
import { AccountSheet } from "./account-sheet";

const ITEM = "min-h-9 gap-2.5 rounded-md px-2.5";
/** Radix check and radio items reserve room for an indicator these rows draw themselves. */
const NO_INDICATOR = "[&>span:first-child]:hidden";

export interface AccountMenuProps {
	compact?: boolean;
	isMobile?: boolean;
	displayName: string;
	email: string;
	avatar?: string;
	/** The person's handle, shown as `@handle` in the menu. */
	handle?: string;
	/** The open workspace (profile). */
	workspace?: string;
	/** The account's plan key, such as `FREE` or `PRO`. */
	tier?: string;
	signedIn: boolean;
	notificationCount?: number;
	showUpgrade?: boolean;
	showStatistics?: boolean;
	/** The account holds a global permission: the menu leads to the admin area. */
	showAdmin?: boolean;
	onSignIn?: () => void | Promise<void>;
	onSignOut?: () => void | Promise<void>;
	onOpenBilling?: () => void | Promise<void>;
	onReportBug?: () => void;
}

function MenuLink({
	href,
	icon,
	children,
	trailing,
}: Readonly<{
	href: string;
	icon: ReactNode;
	children: ReactNode;
	trailing?: ReactNode;
}>) {
	return (
		<DropdownMenuItem asChild className={ITEM}>
			<Link href={href}>
				{icon}
				<span className="flex-1">{children}</span>
				{trailing}
			</Link>
		</DropdownMenuItem>
	);
}

function AccountAndBilling({
	onOpenBilling,
}: Readonly<{ onOpenBilling?: () => void | Promise<void> }>) {
	const { t } = useTranslation(["nav", "common"]);
	const { t: paymentText } = useTranslation("payments");
	const { hub } = useHub();
	return (
		<DropdownMenuSub>
			<DropdownMenuSubTrigger className={ITEM}>
				<UserRound className="size-4 text-muted-foreground" />
				{t("nav:shell.accountAndBilling", "Account and billing")}
			</DropdownMenuSubTrigger>
			<DropdownMenuSubContent className="w-56 p-1.5">
				<MenuLink href="/account" icon={<UserRound />}>
					{t("common:account", "Account")}
				</MenuLink>
				<MenuLink href="/account/purchases" icon={<CreditCard />}>
					{paymentText("purchases", "Purchases")}
				</MenuLink>
				{(hub?.payments?.onboarding_enabled ||
					hub?.payments?.servicing_enabled) && (
					<MenuLink href="/account/payouts" icon={<CreditCard />}>
						{paymentText("payouts", "Payments and payouts")}
					</MenuLink>
				)}
				{onOpenBilling && (
					<DropdownMenuItem
						className={ITEM}
						onSelect={() => {
							void onOpenBilling();
						}}
					>
						<CreditCard />
						<span className="flex-1">{t("common:billing", "Billing")}</span>
						<ExternalLink className="size-3.5" />
					</DropdownMenuItem>
				)}
			</DropdownMenuSubContent>
		</DropdownMenuSub>
	);
}

/** Light, Dark and Auto in the row itself, so trying one keeps the menu open. */
function AppearanceRow() {
	const { t } = useTranslation(["nav", "settings"]);
	const { theme, setTheme } = useTheme();
	const label = t("nav:shell.appearance", "Appearance");
	const names: Record<(typeof THEMES)[number], string> = {
		light: t("settings:theme.light", "Light"),
		dark: t("settings:theme.dark", "Dark"),
		system: t("nav:shell.themeAuto", "Auto"),
	};
	return (
		<div className="flex min-h-9 items-center gap-2.5 px-2.5 text-sm">
			<Moon className="size-4 shrink-0 text-muted-foreground" />
			<span className="flex-1">{label}</span>
			<DropdownMenuRadioGroup
				value={theme ?? "system"}
				onValueChange={setTheme}
				aria-label={label}
				className="flex rounded-lg bg-muted p-0.5"
			>
				{THEMES.map((value) => (
					<DropdownMenuRadioItem
						key={value}
						value={value}
						onSelect={(event) => event.preventDefault()}
						className={cn(
							NO_INDICATOR,
							"rounded-md px-2 py-1 text-xs text-muted-foreground data-[state=checked]:bg-background data-[state=checked]:text-foreground data-[state=checked]:shadow-xs",
						)}
					>
						{names[value]}
					</DropdownMenuRadioItem>
				))}
			</DropdownMenuRadioGroup>
		</div>
	);
}

function LanguageMenu() {
	const { t } = useTranslation("common");
	const { current, available, pending, select } = useLanguagePicker();
	return (
		<DropdownMenuSub>
			<DropdownMenuSubTrigger className={ITEM}>
				<Globe className="size-4 text-muted-foreground" />
				<span className="flex-1">{t("language", "Language")}</span>
				<span className="truncate text-xs text-muted-foreground">
					{current.nativeName}
				</span>
			</DropdownMenuSubTrigger>
			<DropdownMenuSubContent className="max-h-[min(22rem,var(--radix-dropdown-menu-content-available-height))] w-60 overflow-y-auto p-1.5">
				<DropdownMenuRadioGroup
					value={current.code}
					onValueChange={(code) => {
						void select(code);
					}}
				>
					{available.map((language) => (
						<DropdownMenuRadioItem
							key={language.code}
							value={language.code}
							disabled={pending !== undefined && pending !== language.code}
							onSelect={(event) => event.preventDefault()}
							className="min-h-9 rounded-md"
						>
							<span className="flex min-w-0 flex-1 flex-col">
								<span
									className="truncate"
									lang={language.code}
									dir={language.rtl ? "rtl" : undefined}
								>
									{language.nativeName}
								</span>
								{language.name !== language.nativeName && (
									<span className="truncate text-xs text-muted-foreground">
										{language.name}
									</span>
								)}
							</span>
							{pending === language.code && (
								<Loader2 className="size-4 animate-spin text-primary" />
							)}
						</DropdownMenuRadioItem>
					))}
				</DropdownMenuRadioGroup>
			</DropdownMenuSubContent>
		</DropdownMenuSub>
	);
}

function HelpMenu({ onReportBug }: Readonly<{ onReportBug?: () => void }>) {
	const { t } = useTranslation(["nav", "settings", "guide"]);
	return (
		<DropdownMenuSub>
			<DropdownMenuSubTrigger className={ITEM}>
				<GraduationCap className="size-4 text-muted-foreground" />
				{t("nav:shell.help", "Help and learning")}
			</DropdownMenuSubTrigger>
			<DropdownMenuSubContent className="w-60 p-1.5">
				<MenuLink href="/learn" icon={<BookOpen />}>
					{t("nav:shell.courses", "University courses")}
				</MenuLink>
				<DropdownMenuItem asChild className={ITEM}>
					<a href={DOCS_URL} target="_blank" rel="noopener noreferrer">
						<FileText />
						<span className="flex-1">
							{t("settings:documentation", "Documentation")}
						</span>
						<ExternalLink className="size-3.5" />
					</a>
				</DropdownMenuItem>
				<MenuLink href={guideWelcomeHref("question")} icon={<CompassIcon />}>
					{t("guide:menu.tour", "Show me around")}
				</MenuLink>
				{onReportBug && (
					<DropdownMenuItem className={ITEM} onSelect={onReportBug}>
						<Bug />
						{t("nav:shell.reportBug", "Report a bug")}
					</DropdownMenuItem>
				)}
			</DropdownMenuSubContent>
		</DropdownMenuSub>
	);
}

/** The developer mode switch, named for what it unhides. */
function BuilderToolsItem({
	signedIn,
	showStatistics,
}: Readonly<{ signedIn: boolean; showStatistics: boolean }>) {
	const { t } = useTranslation(["nav", "common"]);
	const { developerMode, setDeveloperMode } = useDeveloperMode();
	return (
		<>
			<DropdownMenuCheckboxItem
				checked={developerMode}
				onCheckedChange={(checked) => setDeveloperMode(checked === true)}
				onSelect={(event) => event.preventDefault()}
				className={cn(NO_INDICATOR, ITEM, "py-2")}
			>
				<Code2 className="size-4 text-muted-foreground" />
				<span className="flex flex-1 flex-col leading-tight">
					<span>{t("nav:shell.builderTools", "Builder tools")}</span>
					<span className="text-xs text-muted-foreground">
						{t(
							"nav:shell.builderToolsHint",
							"Flows, packages, templates, tokens",
						)}
					</span>
				</span>
				<Switch
					checked={developerMode}
					tabIndex={-1}
					aria-hidden
					className="pointer-events-none"
				/>
			</DropdownMenuCheckboxItem>
			{signedIn && developerMode && (
				<DropdownMenuGroup className="ml-6 border-l border-border/60 pl-1">
					<MenuLink href="/account/pat" icon={<KeyIcon />}>
						{t("common:token", "Token")}
					</MenuLink>
					<MenuLink href="/settings/sinks" icon={<ZapIcon />}>
						{t("common:activeSinks", "Active Sinks")}
					</MenuLink>
					{showStatistics && (
						<MenuLink href="/settings/statistics" icon={<BarChart3 />}>
							{t("common:boardStatistics", "Board Statistics")}
						</MenuLink>
					)}
				</DropdownMenuGroup>
			)}
		</>
	);
}

function LegalLinks() {
	const { t } = useTranslation("common");
	const legalLinks = useFlowLikeLegalLinks();
	return (
		<DropdownMenuGroup
			aria-label={t("legal.title", "Legal information")}
			className="flex flex-wrap items-center gap-0.5 px-1"
		>
			{legalLinks.map((link) => (
				<DropdownMenuItem
					key={link.kind}
					asChild
					className="h-7 rounded-md px-1.5 text-[11px] text-muted-foreground focus:text-foreground"
				>
					<a href={link.href} target="_blank" rel="noopener noreferrer">
						{link.label}
					</a>
				</DropdownMenuItem>
			))}
		</DropdownMenuGroup>
	);
}

/**
 * The account chip and everything about the person behind it: plan, account, settings,
 * appearance, language, help, Builder tools and signing out. On a phone the chip opens the same
 * as a bottom sheet.
 */
export function AccountMenu(props: Readonly<AccountMenuProps>) {
	if (props.isMobile && !props.compact) return <AccountSheet {...props} />;
	return <AccountDropdown {...props} />;
}

function AccountDropdown({
	compact = false,
	isMobile = false,
	displayName,
	email,
	avatar,
	handle,
	workspace,
	tier,
	signedIn,
	notificationCount = 0,
	showUpgrade = false,
	showStatistics = false,
	showAdmin = false,
	onSignIn,
	onSignOut,
	onOpenBilling,
	onReportBug,
}: Readonly<AccountMenuProps>) {
	const { t } = useTranslation(["nav", "common"]);
	const plan = usePlanName(signedIn ? tier : undefined);
	const subtitle = signedIn
		? joinDot(workspace, plan) || email
		: joinDot(workspace, email);
	const identity = joinDot(handle ? `@${handle}` : email, workspace);
	const count = notificationCount > 99 ? "99+" : notificationCount;
	const face = (
		<TriggerFace
			avatar={avatar}
			displayName={displayName}
			signedIn={signedIn}
			notificationCount={notificationCount}
			compact={compact}
			subtitle={subtitle}
		/>
	);
	const menuLabel = t("nav:shell.accountMenu", "Account and settings");

	return (
		<DropdownMenu>
			<DropdownMenuTrigger asChild>
				{compact ? (
					<button
						type="button"
						aria-label={`${menuLabel}: ${displayName}`}
						title={displayName}
						className="relative flex size-9 shrink-0 items-center justify-center rounded-lg transition-colors hover:bg-sidebar-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring data-[state=open]:bg-sidebar-accent"
					>
						{face}
					</button>
				) : (
					<SidebarMenuButton
						size="lg"
						aria-label={`${menuLabel}: ${displayName}`}
						tooltip={displayName}
						className="gap-2.5 overflow-visible px-2 data-[state=open]:bg-sidebar-accent group-data-[collapsible=icon]:justify-center group-data-[collapsible=icon]:p-0!"
					>
						{face}
					</SidebarMenuButton>
				)}
			</DropdownMenuTrigger>
			<DropdownMenuContent
				side={compact ? (isMobile ? "bottom" : "right") : "top"}
				align={compact ? "end" : "start"}
				sideOffset={8}
				className="w-72 max-w-[calc(100vw-1rem)] rounded-xl p-1.5"
			>
				<DropdownMenuLabel className="flex items-center gap-2.5 px-2.5 py-2 font-normal">
					<AccountAvatar avatar={avatar} displayName={displayName} />
					<span className="grid min-w-0 flex-1 gap-0.5 leading-tight">
						<span className="truncate text-sm font-semibold">
							{displayName}
						</span>
						<span className="truncate text-xs text-muted-foreground">
							{identity}
						</span>
					</span>
				</DropdownMenuLabel>
				{signedIn && <AccountAvailabilityMenu />}
				<DropdownMenuSeparator />
				<DropdownMenuGroup>
					{signedIn && showUpgrade && (
						<MenuLink
							href="/subscription"
							icon={<Sparkles className="size-4 text-primary" />}
						>
							{t("nav:shell.upgradePlan", "Upgrade plan")}
						</MenuLink>
					)}
					{signedIn && <AccountAndBilling onOpenBilling={onOpenBilling} />}
					<MenuLink
						href="/notifications"
						icon={<BellIcon />}
						trailing={
							notificationCount > 0 && (
								<span className="rounded-full bg-primary/10 px-1.5 text-[10px] font-semibold text-primary tabular-nums">
									{count}
								</span>
							)
						}
					>
						{t("common:notifications", "Notifications")}
					</MenuLink>
					{signedIn && (
						<MenuLink href="/settings/devices" icon={<Server />}>
							{t("common:devices", "Devices")}
						</MenuLink>
					)}
					<MenuLink href="/settings" icon={<SettingsIcon />}>
						{t("common:settings", "Settings")}
					</MenuLink>
					{showAdmin && (
						<MenuLink href="/admin" icon={<LayoutDashboard />}>
							{t("common:adminArea", "Admin Area")}
						</MenuLink>
					)}
				</DropdownMenuGroup>
				<DropdownMenuSeparator />
				<AppearanceRow />
				<LanguageMenu />
				<HelpMenu onReportBug={onReportBug} />
				<DropdownMenuSeparator />
				<BuilderToolsItem signedIn={signedIn} showStatistics={showStatistics} />
				{(signedIn ? onSignOut : onSignIn) && (
					<>
						<DropdownMenuSeparator />
						<DropdownMenuItem
							className={ITEM}
							onSelect={() => {
								void (signedIn ? onSignOut?.() : onSignIn?.());
							}}
						>
							{signedIn ? <LogOut /> : <LogInIcon />}
							{signedIn
								? t("common:logOut", "Log out")
								: t("common:logIn", "Log in")}
						</DropdownMenuItem>
					</>
				)}
				<DropdownMenuSeparator />
				<LegalLinks />
			</DropdownMenuContent>
		</DropdownMenu>
	);
}
