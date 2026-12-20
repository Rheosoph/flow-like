"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ArrowLeft,
	BarChart3,
	BellIcon,
	Check,
	ChevronRight,
	Code2,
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
	Sun,
	SunMoon,
	ZapIcon,
} from "lucide-react";
import { useTheme } from "next-themes";
import Link from "next/link";
import { type ReactNode, useCallback, useId, useState } from "react";
import { useDeveloperMode } from "../../hooks/use-developer-mode";
import { cn } from "../../lib/utils";
import {
	PHONE_ROW,
	PhoneSheet,
	PhoneSheetSeparator,
} from "../app-shell/mobile/phone-sheet";
import { useLanguagePicker } from "../language-switcher";
import { useFlowLikeLegalLinks } from "../legal/legal-links";
import { SidebarMenuButton, useSidebar } from "../ui/sidebar";
import { Switch } from "../ui/switch";
import type { AccountMenuProps } from "./account-menu";
import {
	AccountAvatar,
	DOCS_URL,
	THEMES,
	type ThemeChoice,
	TriggerFace,
	joinDot,
	usePlanName,
} from "./account-menu-parts";

const GRID_BUTTON =
	"inline-flex h-12 min-w-0 items-center justify-center gap-2 rounded-xl border border-border px-3 text-sm outline-none transition-colors hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring [&_svg]:size-4 [&_svg]:shrink-0";

const THEME_ICONS: Record<ThemeChoice, typeof Sun> = {
	light: Sun,
	dark: Moon,
	system: SunMoon,
};

function nextTheme(theme: string | undefined): ThemeChoice {
	const index = THEMES.indexOf((theme ?? "system") as ThemeChoice);
	return THEMES[(index + 1) % THEMES.length];
}

function SheetLink({
	href,
	icon,
	children,
	trailing,
	onNavigate,
}: Readonly<{
	href: string;
	icon: ReactNode;
	children: ReactNode;
	trailing?: ReactNode;
	onNavigate: () => void;
}>) {
	return (
		<Link href={href} onClick={onNavigate} className={PHONE_ROW}>
			{icon}
			<span className="min-w-0 flex-1 truncate">{children}</span>
			{trailing}
		</Link>
	);
}

function ExternalRow({
	href,
	icon,
	children,
}: Readonly<{ href: string; icon: ReactNode; children: ReactNode }>) {
	return (
		<a
			href={href}
			target="_blank"
			rel="noopener noreferrer"
			className={PHONE_ROW}
		>
			{icon}
			<span className="min-w-0 flex-1 truncate">{children}</span>
			<ExternalLink className="size-4! text-muted-foreground" />
		</a>
	);
}

function ProfileHeader({
	avatar,
	displayName,
	signedIn,
	plan,
	onNavigate,
}: Readonly<{
	avatar?: string;
	displayName: string;
	signedIn: boolean;
	plan?: string;
	onNavigate: () => void;
}>) {
	const { t } = useTranslation("nav");
	const hint = t("mobile.account.profileHint", "Profile, plan and billing");
	const face = (
		<>
			<AccountAvatar
				avatar={avatar}
				displayName={displayName}
				className="size-10"
			/>
			<span className="flex min-w-0 flex-1 flex-col leading-tight">
				<span className="truncate text-[15px] font-semibold">
					{displayName}
				</span>
				<span className="truncate text-[13px] text-muted-foreground">
					{signedIn ? joinDot(plan, hint) : displayName}
				</span>
			</span>
		</>
	);
	if (!signedIn) {
		return <div className="flex min-h-14 items-center gap-3 px-2">{face}</div>;
	}
	return (
		<Link
			href="/account"
			onClick={onNavigate}
			className="flex min-h-14 items-center gap-3 rounded-xl px-2 outline-none transition-colors hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring"
		>
			{face}
			<ChevronRight className="size-4 shrink-0 text-muted-foreground" />
		</Link>
	);
}

function ThemeButton() {
	const { t } = useTranslation(["nav", "settings"]);
	const { theme, setTheme } = useTheme();
	const current = (theme ?? "system") as ThemeChoice;
	const names: Record<ThemeChoice, string> = {
		light: t("settings:theme.light", "Light"),
		dark: t("settings:theme.dark", "Dark"),
		system: t("nav:shell.themeAuto", "Auto"),
	};
	const Icon = THEME_ICONS[current] ?? SunMoon;
	return (
		<button
			type="button"
			onClick={() => setTheme(nextTheme(current))}
			className={GRID_BUTTON}
		>
			<Icon />
			<span className="truncate">
				{t("nav:mobile.account.theme", "Theme: {{theme}}", {
					theme: names[current] ?? names.system,
				})}
			</span>
		</button>
	);
}

function LanguageButton({ onOpen }: Readonly<{ onOpen: () => void }>) {
	const { t } = useTranslation("common");
	const { current } = useLanguagePicker();
	return (
		<button
			type="button"
			onClick={onOpen}
			aria-label={`${t("language", "Language")}: ${current.nativeName}`}
			className={GRID_BUTTON}
		>
			<Globe />
			<span className="truncate" lang={current.code}>
				{current.nativeName}
			</span>
		</button>
	);
}

function LanguageList({ onBack }: Readonly<{ onBack: () => void }>) {
	const { t } = useTranslation(["common", "nav"]);
	const { current, available, pending, select } = useLanguagePicker();
	return (
		<>
			<button type="button" onClick={onBack} className={PHONE_ROW}>
				<ArrowLeft />
				<span className="flex-1 font-medium">
					{t("common:language", "Language")}
				</span>
			</button>
			<PhoneSheetSeparator />
			<div className="flex flex-col gap-0.5">
				{available.map((language) => {
					const checked = language.code === current.code;
					return (
						<button
							key={language.code}
							type="button"
							aria-pressed={checked}
							disabled={pending !== undefined && pending !== language.code}
							onClick={() => {
								void select(language.code);
							}}
							className={PHONE_ROW}
						>
							<span className="flex min-w-0 flex-1 flex-col leading-tight">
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
							{pending === language.code ? (
								<Loader2 className="animate-spin text-primary" />
							) : (
								checked && <Check className="text-primary" />
							)}
						</button>
					);
				})}
			</div>
		</>
	);
}

/** The developer mode switch, named for what it unhides, with its pages under it when on. */
function BuilderToolsRow({
	signedIn,
	showStatistics,
	onNavigate,
}: Readonly<{
	signedIn: boolean;
	showStatistics: boolean;
	onNavigate: () => void;
}>) {
	const { t } = useTranslation(["nav", "common"]);
	const { developerMode, setDeveloperMode } = useDeveloperMode();
	const switchId = useId();
	return (
		<>
			<label
				htmlFor={switchId}
				className={cn(PHONE_ROW, "min-h-14 cursor-pointer")}
			>
				<Code2 />
				<span className="flex min-w-0 flex-1 flex-col leading-tight">
					<span>{t("nav:shell.builderTools", "Builder tools")}</span>
					<span className="text-xs text-muted-foreground">
						{t(
							"nav:shell.builderToolsHint",
							"Flows, packages, templates, tokens",
						)}
					</span>
				</span>
				<Switch
					id={switchId}
					checked={developerMode}
					onCheckedChange={setDeveloperMode}
				/>
			</label>
			{signedIn && developerMode && (
				<div className="ml-7 border-l border-border/60 pl-1">
					<SheetLink
						href="/account/pat"
						icon={<KeyIcon />}
						onNavigate={onNavigate}
					>
						{t("common:token", "Token")}
					</SheetLink>
					<SheetLink
						href="/settings/sinks"
						icon={<ZapIcon />}
						onNavigate={onNavigate}
					>
						{t("common:activeSinks", "Active Sinks")}
					</SheetLink>
					{showStatistics && (
						<SheetLink
							href="/settings/statistics"
							icon={<BarChart3 />}
							onNavigate={onNavigate}
						>
							{t("common:boardStatistics", "Board Statistics")}
						</SheetLink>
					)}
				</div>
			)}
		</>
	);
}

function LegalRow() {
	const { t } = useTranslation("common");
	const legalLinks = useFlowLikeLegalLinks();
	return (
		<nav
			aria-label={t("legal.title", "Legal information")}
			className="flex flex-wrap items-center gap-x-1 px-1 pt-1"
		>
			{legalLinks.map((link) => (
				<a
					key={link.kind}
					href={link.href}
					target="_blank"
					rel="noopener noreferrer"
					className="inline-flex min-h-9 items-center rounded-md px-2 text-xs text-muted-foreground hover:text-foreground"
				>
					{link.label}
				</a>
			))}
		</nav>
	);
}

function NotificationCount({ count }: Readonly<{ count: number }>) {
	if (count <= 0) return null;
	return (
		<span className="rounded-full bg-primary/10 px-2 py-0.5 text-xs font-semibold text-primary tabular-nums">
			{count > 99 ? "99+" : count}
		</span>
	);
}

/** The account menu on a phone: the drawer's account row opens it as a bottom sheet. */
export function AccountSheet({
	displayName,
	email,
	avatar,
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
}: Readonly<AccountMenuProps>) {
	const { t } = useTranslation(["nav", "common", "settings"]);
	const { setOpenMobile } = useSidebar();
	const [open, setOpen] = useState(false);
	const [view, setView] = useState<"main" | "language">("main");
	const plan = usePlanName(signedIn ? tier : undefined);
	const subtitle = signedIn
		? joinDot(workspace, plan) || email
		: joinDot(workspace, email);
	const menuLabel = t("nav:shell.accountMenu", "Account and settings");

	const onOpenChange = useCallback((next: boolean) => {
		setOpen(next);
		if (!next) setView("main");
	}, []);
	const navigate = useCallback(() => {
		onOpenChange(false);
		setOpenMobile(false);
	}, [onOpenChange, setOpenMobile]);
	const run = useCallback(
		(action?: () => void | Promise<void>) => {
			onOpenChange(false);
			void action?.();
		},
		[onOpenChange],
	);
	const sessionAction = signedIn ? onSignOut : onSignIn;

	return (
		<>
			<SidebarMenuButton
				size="lg"
				aria-label={`${menuLabel}: ${displayName}`}
				aria-haspopup="dialog"
				aria-expanded={open}
				onClick={() => setOpen(true)}
				className="h-14 gap-2.5 overflow-visible px-2"
			>
				<TriggerFace
					avatar={avatar}
					displayName={displayName}
					signedIn={signedIn}
					notificationCount={notificationCount}
					compact={false}
					subtitle={subtitle}
				/>
			</SidebarMenuButton>
			<PhoneSheet open={open} onOpenChange={onOpenChange} title={menuLabel}>
				{view === "language" ? (
					<LanguageList onBack={() => setView("main")} />
				) : (
					<>
						<ProfileHeader
							avatar={avatar}
							displayName={displayName}
							signedIn={signedIn}
							plan={plan}
							onNavigate={navigate}
						/>
						<div className="grid grid-cols-2 gap-2 px-1 pt-1.5 pb-2">
							<ThemeButton />
							<LanguageButton onOpen={() => setView("language")} />
						</div>
						<SheetLink
							href="/settings"
							icon={<SettingsIcon />}
							onNavigate={navigate}
						>
							{t("common:settings", "Settings")}
						</SheetLink>
						{showAdmin && (
							<SheetLink
								href="/admin"
								icon={<LayoutDashboard />}
								onNavigate={navigate}
							>
								{t("common:adminArea", "Admin Area")}
							</SheetLink>
						)}
						<SheetLink
							href="/notifications"
							icon={<BellIcon />}
							trailing={<NotificationCount count={notificationCount} />}
							onNavigate={navigate}
						>
							{t("common:notifications", "Notifications")}
						</SheetLink>
						{signedIn && (
							<SheetLink
								href="/settings/devices"
								icon={<Server />}
								onNavigate={navigate}
							>
								{t("common:devices", "Devices")}
							</SheetLink>
						)}
						<SheetLink
							href="/learn"
							icon={<GraduationCap />}
							onNavigate={navigate}
						>
							{t("common:university", "University")}
						</SheetLink>
						<ExternalRow href={DOCS_URL} icon={<FileText />}>
							{t("nav:mobile.account.help", "Help and docs")}
						</ExternalRow>
						{signedIn && showUpgrade && (
							<SheetLink
								href="/subscription"
								icon={<Sparkles className="text-primary" />}
								onNavigate={navigate}
							>
								{t("nav:shell.upgradePlan", "Upgrade plan")}
							</SheetLink>
						)}
						{signedIn && onOpenBilling && (
							<button
								type="button"
								onClick={() => run(onOpenBilling)}
								className={PHONE_ROW}
							>
								<CreditCard />
								<span className="flex-1">{t("common:billing", "Billing")}</span>
								<ExternalLink className="size-4! text-muted-foreground" />
							</button>
						)}
						<PhoneSheetSeparator />
						<BuilderToolsRow
							signedIn={signedIn}
							showStatistics={showStatistics}
							onNavigate={navigate}
						/>
						{sessionAction && (
							<button
								type="button"
								onClick={() => run(sessionAction)}
								className={PHONE_ROW}
							>
								{signedIn ? <LogOut /> : <LogInIcon />}
								<span className="flex-1">
									{signedIn
										? t("common:logOut", "Log out")
										: t("common:logIn", "Log in")}
								</span>
							</button>
						)}
						<LegalRow />
					</>
				)}
			</PhoneSheet>
		</>
	);
}
