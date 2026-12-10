"use client";
import {
	AnimatedBrainIcon,
	AnimatedDashboardIcon,
	AnimatedExploreAppsIcon,
	AnimatedFlowsIcon,
	AnimatedHomeIcon,
	AnimatedLibraryIcon,
	AnimatedPackageIcon,
	AnimatedSettingsIcon,
	AnimatedSidebarIcon,
	AnimatedStudyHatIcon,
	AnimatedThemeIcon,
	Button,
	Collapsible,
	CollapsibleContent,
	CollapsibleTrigger,
	Dialog,
	DialogClose,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	DialogTrigger,
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuSeparator,
	DropdownMenuShortcut,
	DropdownMenuTrigger,
	FlowBackground,
	GlobalPermission,
	GuideDock,
	IBitTypes,
	Input,
	Label,
	LanguageSwitcher,
	MobileHeader,
	MobileHeaderProvider,
	Sidebar,
	SidebarContent,
	SidebarFooter,
	SidebarGroup,
	SidebarGroupLabel,
	SidebarHeader,
	SidebarInset,
	SidebarMenu,
	SidebarMenuButton,
	SidebarMenuItem,
	SidebarMenuSub,
	SidebarMenuSubButton,
	SidebarMenuSubItem,
	SidebarProvider,
	SidebarRail,
	Textarea,
	clearStoredPat,
	guideTargetForNav,
	useBackend,
	useDeveloperMode,
	useInvalidateInvoke,
	useInvoke,
	useSidebar,
	userDisplayName,
} from "@flow-like/flow-like-ui";
import { AccountMenu } from "@flow-like/flow-like-ui/components/account/account-menu";
import { AccountMenuProvider } from "@flow-like/flow-like-ui/components/account/account-menu-context";
import { UsernamePrompt } from "@flow-like/flow-like-ui/components/account/username-prompt";
import { BOTS_ROUTE } from "@flow-like/flow-like-ui/components/bots-tab/dock-selection";
import {
	BotsNavAvatar,
	BotsNavBotAvatar,
	type BotsNavTarget,
	useBotsNavTarget,
} from "@flow-like/flow-like-ui/components/global-chat/bots-nav-avatar";
import { ChatActivityBadge } from "@flow-like/flow-like-ui/components/global-chat/chat-activity";
import { ImportHubProfileDialog } from "@flow-like/flow-like-ui/components/profile-templates";
import { ProfileAvatar } from "@flow-like/flow-like-ui/components/profile/profile-avatar";
import { appDenProps } from "@flow-like/flow-like-ui/lib/bot-den/app-targets";
import { ownsWindowChrome } from "@flow-like/flow-like-ui/lib/chrome-route";
import { useClientRouter } from "@flow-like/flow-like-ui/lib/client-navigation";
import { clearPageSurfaceCache } from "@flow-like/flow-like-ui/lib/page-surface-cache";
import { useTranslation } from "@flow-like/locales";
import { createId } from "@paralleldrive/cuid2";
import { motion } from "framer-motion";
import {
	Check,
	ChevronRight,
	ChevronsUpDown,
	Download,
	Edit3Icon,
	LogInIcon,
	type LucideIcon,
	Plus,
} from "lucide-react";
import { useTheme } from "next-themes";
import Link from "next/link";
import { usePathname, useSearchParams } from "next/navigation";
import {
	type ComponentType,
	useCallback,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useAuth } from "react-oidc-context";
import { toast } from "sonner";
import { accountQueryDeps } from "../lib/account-query";
import { fetcher } from "../lib/api";
import { getPublicApiUrl } from "../lib/public-config";
import { currentRelativeUrl } from "../lib/return-url";
import { Shortcuts } from "./shortcuts";

/** Labels are rebuilt per render so a language switch relabels the sidebar. */
function useNavData() {
	const { t } = useTranslation(["common", "settings", "nav"]);
	return useMemo(
		() => ({
			navMain: [
				{
					title: t("home", "Home"),
					url: "/",
					icon: AnimatedHomeIcon,
					isActive: true,
					permission: false,
					items: [],
				},
				{
					title: t("nav:bots", "Bots"),
					url: BOTS_ROUTE,
					icon: BotsNavAvatar,
					isActive: false,
					permission: false,
					items: [],
				},
				{
					title: t("explore", "Explore"),
					url: "/store/explore",
					icon: AnimatedExploreAppsIcon,
					isActive: false,
					permission: false,
					items: [],
				},
				{
					title: t("exploreModels", "Explore Models"),
					url: "/settings/ai",
					icon: AnimatedBrainIcon,
					isActive: false,
					permission: false,
					devOnly: true,
					items: [],
				},
				{
					title: t("myApps", "My Apps"),
					url: "/library",
					icon: AnimatedLibraryIcon,
					isActive: false,
					permission: false,
					items: [],
				},
				{
					title: t("university", "University"),
					url: "/learn",
					icon: AnimatedStudyHatIcon,
					isActive: false,
					permission: false,
					items: [
						{
							title: t("overview", "Overview"),
							url: "/learn",
						},
						{
							title: t("settings:documentation", "Documentation"),
							url: "https://docs.flow-like.com",
							external: true,
						},
					],
				},
				{
					title: t("admin", "Admin"),
					url: "/admin",
					icon: AnimatedDashboardIcon,
					permission: true,
					items: [],
				},
			],
			navDev: [
				{
					title: t("packages", "Packages"),
					url: "/store/packages?tab=mine",
					icon: AnimatedPackageIcon,
					isActive: false,
					devOnly: true,
					activePaths: ["/developer", "/store/package-workspace"],
				},
			],
		}),
		[t],
	);
}

export function AppSidebar({
	children,
}: Readonly<{ children: React.ReactNode }>) {
	// Guard localStorage usage for SSR and provide a sensible default.
	const defaultOpen =
		typeof window !== "undefined"
			? localStorage.getItem("sidebar_state") === "true"
			: true;
	const chromeless = ownsWindowChrome(usePathname());

	return (
		<AccountMenuProvider value={NavUser}>
			<SidebarProvider defaultOpen={defaultOpen} enableShortcut={!chromeless}>
				<GlobalChrome chromeless={chromeless} />
				<UsernamePrompt />
				<main
					className="w-full h-dvh flex flex-col overflow-hidden"
					style={{
						paddingTop: "var(--fl-safe-top, env(safe-area-inset-top, 0px))",
					}}
				>
					<MobileHeaderProvider>
						<MobileHeader />
						<SidebarInset
							className="relative flex flex-col flex-1 min-h-0 h-full overflow-hidden"
							style={{
								paddingBottom:
									"var(--fl-safe-bottom, env(safe-area-inset-bottom, 0px))",
							}}
						>
							<FlowBackground className="flex flex-col flex-1 min-h-0">
								{children}
							</FlowBackground>
						</SidebarInset>
					</MobileHeaderProvider>
				</main>
			</SidebarProvider>
		</AccountMenuProvider>
	);
}

/**
 * The global sidebar, absent on routes that draw their own navigation.
 *
 * Unmounted rather than collapsed: `setOpen` writes `sidebar_state` to
 * localStorage unconditionally, so collapsing here would rewrite the user's
 * preference for every other route. Mobile keeps it — there it is a Radix Sheet
 * costing no layout space, and `MobileHeader`'s trigger is the only way to it.
 *
 * Must stay a child of `SidebarProvider`; `useSidebar` throws outside it.
 */
function GlobalChrome({ chromeless }: Readonly<{ chromeless: boolean }>) {
	const { isMobile, openMobile, setOpenMobile } = useSidebar();

	useEffect(() => {
		// A Sheet torn down mid-open strands `pointer-events: none` on the body.
		if (chromeless && !isMobile && openMobile) setOpenMobile(false);
	}, [chromeless, isMobile, openMobile, setOpenMobile]);

	if (chromeless && !isMobile) return null;
	return <InnerSidebar />;
}

function InnerSidebar() {
	const router = useClientRouter();
	const { open, toggleSidebar } = useSidebar();
	const { setTheme } = useTheme();
	const { t } = useTranslation(["common", "settings"]);
	const data = useNavData();

	return (
		<Sidebar collapsible="icon" side="left">
			<SidebarHeader>
				<Profiles />
			</SidebarHeader>
			<SidebarContent>
				<NavMain items={data.navMain} devItems={data.navDev} />
				<Shortcuts />
				<Flows />
			</SidebarContent>
			<SidebarFooter>
				<GuideDock />
				<div className="flex flex-col gap-1">
					<LanguageSwitcher />
					<DropdownMenu>
						<DropdownMenuTrigger asChild>
							<MotionSidebarMenuButton initial="initial" whileHover="hover">
								<motion.div variants={iconVariants}>
									<AnimatedThemeIcon />
								</motion.div>
								<span>{t("settings:theme.toggle")}</span>
							</MotionSidebarMenuButton>
						</DropdownMenuTrigger>
						<DropdownMenuContent align="center" side="right">
							<DropdownMenuItem onClick={() => setTheme("light")}>
								{t("settings:theme.light")}
							</DropdownMenuItem>
							<DropdownMenuItem onClick={() => setTheme("dark")}>
								{t("settings:theme.dark")}
							</DropdownMenuItem>
							<DropdownMenuItem onClick={() => setTheme("system")}>
								{t("settings:theme.system")}
							</DropdownMenuItem>
						</DropdownMenuContent>
					</DropdownMenu>

					<a href="/settings">
						<MotionSidebarMenuButton
							tooltip={t("settings", "Settings")}
							initial="initial"
							whileHover="hover"
						>
							<motion.div variants={iconVariants}>
								<AnimatedSettingsIcon className="size-4" />
							</motion.div>
							<span className="w-full flex flex-row items-center justify-between">
								{t("settings", "Settings")}
							</span>
						</MotionSidebarMenuButton>
					</a>
					<MotionSidebarMenuButton
						tooltip={t("toggleSidebar", "Toggle Sidebar")}
						onClick={toggleSidebar}
						initial="initial"
						whileHover="hover"
					>
						<div>
							<AnimatedSidebarIcon className="size-4" isOpen={open} />
						</div>
						<span className="w-full flex flex-row items-center justify-between">
							{t("toggleSidebar", "Toggle Sidebar")}{" "}
							<span className="ml-auto text-xs tracking-widest text-muted-foreground">
								{"⌘B"}
							</span>
						</span>
					</MotionSidebarMenuButton>
				</div>
				<SidebarMenu>
					<SidebarMenuItem>
						<NavUser />
					</SidebarMenuItem>
				</SidebarMenu>
			</SidebarFooter>
			<SidebarRail />
		</Sidebar>
	);
}

function Profiles() {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	const { isMobile } = useSidebar();
	const auth = useAuth();
	const [createDialogOpen, setCreateDialogOpen] = useState(false);
	const [importDialogOpen, setImportDialogOpen] = useState(false);
	const [newProfileName, setNewProfileName] = useState("");
	const [newProfileDescription, setNewProfileDescription] = useState("");
	const [isCreating, setIsCreating] = useState(false);
	const [createError, setCreateError] = useState<string | null>(null);
	const createBusy = useRef(false);
	const pendingProfileId = useRef<string | null>(null);
	const authQueryDeps = accountQueryDeps(backend.userState, auth);
	const currentProfile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
		Boolean(auth.isAuthenticated),
		authQueryDeps,
	);

	const allProfiles = useInvoke(
		backend.userState.getAllSettingsProfiles,
		backend.userState,
		[],
		Boolean(auth.isAuthenticated),
		authQueryDeps,
	);

	const profiles = allProfiles.data ?? [];

	const handleProfileChange = useCallback(
		async (id: string) => {
			// Save selected profile ID to localStorage
			if (typeof window !== "undefined") {
				localStorage.setItem("flow-like-profile-id", id);
			}
			await Promise.allSettled([
				invalidate(backend.userState.getProfile, []),
				invalidate(backend.userState.getSettingsProfile, []),
				invalidate(backend.appState.getApps, []),
				invalidate(backend.bitState.searchBits, [
					{
						bit_types: [
							IBitTypes.Llm,
							IBitTypes.Vlm,
							IBitTypes.SystemOne,
							IBitTypes.Forecasting,
							IBitTypes.Tts,
							IBitTypes.Stt,
							IBitTypes.Embedding,
							IBitTypes.ImageEmbedding,
						],
					},
				]),
				invalidate(backend.bitState.searchBits, [
					{
						bit_types: [IBitTypes.Template],
					},
				]),
			]);
		},
		[invalidate, backend],
	);

	const handleCreateProfile = useCallback(async () => {
		if (
			!newProfileName.trim() ||
			newProfileName.length > 100 ||
			!currentProfile.data ||
			createBusy.current
		)
			return;

		createBusy.current = true;
		setCreateError(null);
		setIsCreating(true);
		try {
			if (!auth.user?.access_token)
				throw new Error("Sign in to create a profile.");
			pendingProfileId.current ??= createId();
			const newProfileId = pendingProfileId.current;
			const hubUrl = currentProfile.data.hub_profile.hub || getPublicApiUrl();

			const response = await fetch(
				`${getPublicApiUrl()}/api/v1/profile/${newProfileId}`,
				{
					method: "POST",
					headers: {
						"Content-Type": "application/json",
						...(auth?.user?.access_token && {
							Authorization: `Bearer ${auth.user.access_token}`,
						}),
					},
					body: JSON.stringify({
						name: newProfileName.trim(),
						description: newProfileDescription.trim() || null,
						hub: hubUrl,
						hubs: [hubUrl],
						home_default_id:
							currentProfile.data.hub_profile.home_default_id ?? null,
					}),
				},
			);

			if (!response.ok)
				throw new Error(
					"Could not create the profile. Check your connection and try again.",
				);
			{
				const createdProfile = await response.json();
				const createdProfileId =
					createdProfile?.profile?.id ?? createdProfile?.id ?? newProfileId;
				if (createdProfileId && typeof window !== "undefined") {
					localStorage.setItem("flow-like-profile-id", createdProfileId);
				}

				// Refresh profile data
				await Promise.allSettled([
					invalidate(backend.userState.getProfile, []),
					invalidate(backend.userState.getSettingsProfile, []),
					invalidate(backend.userState.getAllSettingsProfiles, []),
				]);

				pendingProfileId.current = null;
				setCreateDialogOpen(false);
				setNewProfileName("");
				setNewProfileDescription("");
			}
		} catch (error) {
			setCreateError(
				error instanceof Error
					? error.message
					: "Could not create the profile. Try again.",
			);
		} finally {
			createBusy.current = false;
			setIsCreating(false);
		}
	}, [
		newProfileName,
		newProfileDescription,
		currentProfile.data,
		auth,
		invalidate,
		backend,
	]);

	return (
		<SidebarMenu>
			<SidebarMenuItem>
				<DropdownMenu>
					<DropdownMenuTrigger asChild>
						<MotionSidebarMenuButton
							size="lg"
							className="data-[state=open]:bg-sidebar-accent data-[state=open]:text-sidebar-accent-foreground relative"
							initial="initial"
							whileHover="hover"
						>
							<div className="flex relative aspect-square size-8 items-center justify-center rounded-lg">
								<ProfileAvatar
									className="h-8 w-8 rounded-lg"
									profile={currentProfile.data?.hub_profile}
								/>
							</div>
							<div className="grid flex-1 text-left text-sm leading-tight pl-1">
								<span className="truncate font-semibold">
									{currentProfile.data?.hub_profile.name}
								</span>
								<span className="truncate text-xs">
									{currentProfile.data?.hub_profile.hub?.replaceAll(
										"https://",
										"",
									)}
								</span>
							</div>
							<motion.div variants={iconVariants}>
								<ChevronsUpDown className="ml-auto" />
							</motion.div>
						</MotionSidebarMenuButton>
					</DropdownMenuTrigger>
					<DropdownMenuContent
						className="w-[--radix-dropdown-menu-trigger-width] min-w-56 rounded-lg"
						align="start"
						side={isMobile ? "bottom" : "right"}
						sideOffset={4}
					>
						<DropdownMenuLabel className="text-xs text-muted-foreground">
							{t("profile", "Profile")}
						</DropdownMenuLabel>
						{profiles
							.filter(
								(profile) => profile.hub_profile.id && profile.hub_profile.name,
							)
							.map((profile, index) => {
								const isCurrentProfile =
									profile.hub_profile.id ===
									currentProfile.data?.hub_profile.id;
								return (
									<DropdownMenuItem
										key={profile.hub_profile.id}
										onClick={async () => {
											if (profile.hub_profile.id)
												handleProfileChange(profile.hub_profile.id);
										}}
										className="gap-4 p-2"
									>
										<div className="flex size-6 items-center justify-center rounded-sm">
											<ProfileAvatar
												className="h-8 w-8 rounded-sm"
												profile={profile.hub_profile}
											/>
										</div>
										{profile.hub_profile.name || "Unnamed Profile"}
										{isCurrentProfile && <Check className="ml-auto size-4" />}
										<DropdownMenuShortcut>⌘{index + 1}</DropdownMenuShortcut>
									</DropdownMenuItem>
								);
							})}
						<DropdownMenuSeparator />
						<Dialog
							open={createDialogOpen}
							onOpenChange={(value) => {
								if (!createBusy.current) setCreateDialogOpen(value);
							}}
						>
							<DialogTrigger asChild>
								<DropdownMenuItem
									className="gap-2 p-2"
									onSelect={(e) => e.preventDefault()}
								>
									<div className="flex size-6 items-center justify-center rounded-md border bg-background">
										<Plus className="size-4" />
									</div>
									<div className="font-medium text-muted-foreground">
										{t("newProfile", "New profile")}
									</div>
								</DropdownMenuItem>
							</DialogTrigger>
							<DialogContent className="sm:max-w-md">
								<DialogHeader>
									<DialogTitle>
										{t("createNewProfile", "Create New Profile")}
									</DialogTitle>
									<DialogDescription>
										{"Create a new profile to organize your apps and settings."}
									</DialogDescription>
								</DialogHeader>
								<div className="grid gap-4 py-4">
									<div className="space-y-2">
										<Label htmlFor="new-profile-name">Name</Label>
										<Input
											id="new-profile-name"
											maxLength={100}
											disabled={isCreating}
											value={newProfileName}
											onChange={(e) => setNewProfileName(e.target.value)}
											placeholder={t("profileName", "Profile name")}
											autoFocus
										/>
									</div>
									<div className="space-y-2">
										<Label htmlFor="new-profile-description">
											{t("descriptionOptional", "Description (optional)")}
										</Label>
										<Textarea
											id="new-profile-description"
											disabled={isCreating}
											value={newProfileDescription}
											onChange={(e) => setNewProfileDescription(e.target.value)}
											placeholder={t(
												"shortDescription",
												"Short description...",
											)}
											rows={3}
										/>
									</div>
								</div>
								{createError && (
									<p role="alert" className="text-sm text-destructive">
										{createError}
									</p>
								)}
								<DialogFooter>
									<DialogClose asChild>
										<Button variant="ghost" disabled={isCreating}>
											{t("cancel", "Cancel")}
										</Button>
									</DialogClose>
									<Button
										onClick={handleCreateProfile}
										disabled={
											!newProfileName.trim() ||
											newProfileName.length > 100 ||
											!currentProfile.data ||
											isCreating
										}
									>
										{isCreating ? "Creating..." : "Create"}
									</Button>
								</DialogFooter>
							</DialogContent>
						</Dialog>
						<DropdownMenuItem
							className="gap-2 p-2"
							onSelect={() => setImportDialogOpen(true)}
						>
							<div className="flex size-6 items-center justify-center rounded-md border bg-background">
								<Download className="size-4" />
							</div>
							<div className="font-medium text-muted-foreground">
								{t("importHubProfile", "Import hub profile")}
							</div>
						</DropdownMenuItem>
						<a href="/settings/profiles">
							<DropdownMenuItem className="gap-2 p-2">
								<div className="flex size-6 items-center justify-center rounded-md border bg-background">
									<Edit3Icon className="size-4" />
								</div>
								<div className="font-medium text-muted-foreground">
									{t("editProfile", "Edit profile")}
								</div>
							</DropdownMenuItem>
						</a>
					</DropdownMenuContent>
				</DropdownMenu>
			</SidebarMenuItem>
			<ImportHubProfileDialog
				open={importDialogOpen}
				onOpenChange={setImportDialogOpen}
				allowCustomHub={false}
				onImported={async (result) => {
					await Promise.allSettled([
						invalidate(backend.userState.getProfiles, []),
						invalidate(backend.userState.getAllSettingsProfiles, []),
					]);
					if (result.profile.id) {
						await handleProfileChange(result.profile.id);
					}
					if (backend.botState?.listBots) {
						await invalidate(backend.botState.listBots, []);
					}
				}}
			/>
		</SidebarMenu>
	);
}

type NavIcon = LucideIcon | ComponentType<{ className?: string }>;

interface INavItem {
	title: string;
	url: string;
	icon?: NavIcon;
	isActive?: boolean;
	permission?: boolean;
	devOnly?: boolean;
	activePaths?: string[];
	items?: {
		title: string;
		url: string;
		external?: boolean;
		permission?: GlobalPermission;
	}[];
}

const MotionLink = motion.create(Link);
const MotionSidebarMenuButton = motion.create(SidebarMenuButton);

const iconVariants = {
	initial: { scale: 1, rotate: 0 },
	hover: {
		scale: 1.1,
		rotate: 5,
		transition: { type: "spring", stiffness: 400, damping: 10 },
	},
};

function isWithinPath(pathname: string, path: string): boolean {
	return pathname === path || pathname.startsWith(`${path}/`);
}

function isItemActive(item: INavItem, pathname: string): boolean {
	const itemPath = item.url.split(/[?#]/, 1)[0];
	if (pathname === itemPath) return true;
	if (itemPath !== "/" && pathname.startsWith(`${itemPath}/`)) return true;
	if (item.activePaths?.some((path) => isWithinPath(pathname, path)))
		return true;
	return item.items?.some((sub) => isWithinPath(pathname, sub.url)) ?? false;
}

function NavFlatItem({
	item,
	pathname,
	bots,
}: Readonly<{ item: INavItem; pathname: string; bots?: BotsNavTarget }>) {
	const active = isItemActive(item, pathname);
	return (
		<SidebarMenuItem>
			<SidebarMenuButton
				asChild
				isActive={active}
				tooltip={item.title}
				className={
					bots
						? "overflow-visible pr-9 group-data-[collapsible=icon]:justify-center group-data-[collapsible=icon]:p-0!"
						: undefined
				}
			>
				<MotionLink
					href={bots?.href ?? item.url}
					data-guide={guideTargetForNav(item.url)}
					aria-current={active ? "page" : undefined}
					initial="initial"
					whileHover="hover"
				>
					{bots ? (
						<div className="flex size-4 shrink-0 items-center justify-center">
							<BotsNavBotAvatar botId={bots.botId} />
						</div>
					) : (
						item.icon && (
							<motion.div variants={iconVariants}>
								<item.icon className="size-4" />
							</motion.div>
						)
					)}
					<span
						className={
							bots ? "group-data-[collapsible=icon]:sr-only" : undefined
						}
					>
						{item.title}
					</span>
				</MotionLink>
			</SidebarMenuButton>
			{bots && (
				<ChatActivityBadge className="pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 group-data-[collapsible=icon]:right-0 group-data-[collapsible=icon]:top-0 group-data-[collapsible=icon]:translate-y-0" />
			)}
		</SidebarMenuItem>
	);
}

/** The Bots entry opens the bot its avatar shows. */
function BotsNavFlatItem(
	props: Readonly<{ item: INavItem; pathname: string }>,
) {
	return <NavFlatItem {...props} bots={useBotsNavTarget()} />;
}

function NavEntry(props: Readonly<{ item: INavItem; pathname: string }>) {
	return props.item.url === BOTS_ROUTE ? (
		<BotsNavFlatItem {...props} />
	) : (
		<NavFlatItem {...props} />
	);
}

function NavCollapsible({
	item,
	pathname,
	sidebarOpen,
	onNavigate,
}: Readonly<{
	item: INavItem;
	pathname: string;
	sidebarOpen: boolean;
	onNavigate: (url: string) => void;
}>) {
	const active = isItemActive(item, pathname);
	return (
		<Collapsible
			asChild
			defaultOpen={
				(localStorage.getItem(`sidebar:${item.title}`) ??
					(item.isActive ? "open" : "closed")) === "open"
			}
			onOpenChange={(isOpen) => {
				localStorage.setItem(
					`sidebar:${item.title}`,
					isOpen ? "open" : "closed",
				);
			}}
			className="group/collapsible"
		>
			<SidebarMenuItem>
				<CollapsibleTrigger asChild>
					<MotionSidebarMenuButton
						isActive={active}
						tooltip={item.title}
						initial="initial"
						whileHover="hover"
						onClick={() => {
							if (!sidebarOpen) onNavigate(item.url);
						}}
						onMouseDown={(e) => {
							if (e.button === 1) {
								e.preventDefault();
								window.open(item.url, "_blank", "noopener,noreferrer");
							}
						}}
					>
						{item.icon && (
							<motion.div variants={iconVariants}>
								<item.icon className="size-4" />
							</motion.div>
						)}
						<span>{item.title}</span>
						<ChevronRight className="ml-auto transition-transform duration-200 group-data-[state=open]/collapsible:rotate-90" />
					</MotionSidebarMenuButton>
				</CollapsibleTrigger>
				<CollapsibleContent>
					<SidebarMenuSub>
						{item.items?.map((subItem) => (
							<SidebarMenuSubItem key={subItem.title}>
								<SidebarMenuSubButton
									asChild
									isActive={
										pathname === subItem.url ||
										pathname.startsWith(`${subItem.url}/`)
									}
								>
									{subItem.external ? (
										<a
											href={subItem.url}
											target="_blank"
											rel="noopener noreferrer"
										>
											<span>{subItem.title}</span>
										</a>
									) : (
										<Link
											href={subItem.url}
											aria-current={
												pathname === subItem.url ||
												pathname.startsWith(`${subItem.url}/`)
													? "page"
													: undefined
											}
										>
											<span>{subItem.title}</span>
										</Link>
									)}
								</SidebarMenuSubButton>
							</SidebarMenuSubItem>
						))}
					</SidebarMenuSub>
				</CollapsibleContent>
			</SidebarMenuItem>
		</Collapsible>
	);
}

function NavMain({
	items,
	devItems,
}: Readonly<{
	items: INavItem[];
	devItems: INavItem[];
}>) {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const router = useClientRouter();
	const pathname = usePathname();
	const { open } = useSidebar();
	const { developerMode } = useDeveloperMode();
	const auth = useAuth();
	const info = useInvoke(
		backend.userState.getInfo,
		backend.userState,
		[],
		Boolean(auth.isAuthenticated),
		accountQueryDeps(backend.userState, auth),
	);

	return (
		<>
			<SidebarGroup>
				<SidebarGroupLabel>{t("navigation", "Navigation")}</SidebarGroupLabel>
				<SidebarMenu>
					{items
						.filter((item) => !item.permission)
						.filter((item) => !item.devOnly || developerMode)
						.map((item) =>
							item.items && item.items.length > 0 ? (
								<NavCollapsible
									key={item.title}
									item={item}
									pathname={pathname}
									sidebarOpen={open}
									onNavigate={router.push}
								/>
							) : (
								<NavEntry key={item.title} item={item} pathname={pathname} />
							),
						)}
				</SidebarMenu>
			</SidebarGroup>
			{developerMode && devItems.length > 0 && (
				<SidebarGroup>
					<SidebarGroupLabel>
						{t("development", "Development")}
					</SidebarGroupLabel>
					<SidebarMenu>
						{devItems.map((item) =>
							item.items && item.items.length > 0 ? (
								<NavCollapsible
									key={item.title}
									item={item}
									pathname={pathname}
									sidebarOpen={open}
									onNavigate={router.push}
								/>
							) : (
								<NavEntry key={item.title} item={item} pathname={pathname} />
							),
						)}
					</SidebarMenu>
				</SidebarGroup>
			)}
			{(info.data?.permission ?? 0) > 0 && (
				<SidebarGroup>
					<SidebarGroupLabel>{t("adminArea", "Admin Area")}</SidebarGroupLabel>
					<SidebarMenu>
						{items
							.filter(
								(item) =>
									item.permission &&
									(!item.items?.length ||
										typeof item.items.find((subitem) =>
											new GlobalPermission(
												info.data?.permission ?? 0,
											).hasPermission(
												subitem.permission ?? GlobalPermission.Admin,
											),
										) !== "undefined"),
							)
							.map((item) =>
								item.items && item.items.length > 0 ? (
									<NavCollapsible
										key={item.title}
										item={{
											...item,
											items: item.items?.filter((sub) =>
												new GlobalPermission(
													info.data?.permission ?? 0,
												).hasPermission(
													sub.permission ?? GlobalPermission.Admin,
												),
											),
										}}
										pathname={pathname}
										sidebarOpen={open}
										onNavigate={router.push}
									/>
								) : (
									<SidebarMenuItem key={item.title}>
										<SidebarMenuButton
											asChild
											variant={pathname === item.url ? "outline" : "default"}
											tooltip={item.title}
										>
											<MotionLink
												href={item.url}
												initial="initial"
												whileHover="hover"
											>
												{item.icon && (
													<motion.div variants={iconVariants}>
														<item.icon className="size-4" />
													</motion.div>
												)}
												<span>{item.title}</span>
											</MotionLink>
										</SidebarMenuButton>
									</SidebarMenuItem>
								),
							)}
					</SidebarMenu>
				</SidebarGroup>
			)}
		</>
	);
}

export function NavUser({
	compact = false,
}: Readonly<{ compact?: boolean }> = {}) {
	const { t } = useTranslation(["common", "flow"]);
	const { isMobile } = useSidebar();
	const auth = useAuth();
	const backend = useBackend();
	const { developerMode } = useDeveloperMode();
	const [isSigningIn, setIsSigningIn] = useState(false);
	const authQueryDeps = accountQueryDeps(backend.userState, auth);
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
		Boolean(auth?.isAuthenticated),
		authQueryDeps,
	);
	const info = useInvoke(
		backend.userState.getInfo,
		backend.userState,
		[],
		Boolean(auth?.isAuthenticated),
		authQueryDeps,
	);

	const displayName: string = useMemo(
		() =>
			userDisplayName(
				auth?.isAuthenticated ? info.data : undefined,
				t("account", "Account"),
			),
		[info.data, auth?.isAuthenticated, t],
	);

	const email: string = useMemo(() => {
		return auth?.isAuthenticated
			? (info.data?.email ?? "")
			: t("flow:signedOut", "Signed out");
	}, [info.data, auth?.isAuthenticated, t]);

	const notifications = useInvoke(
		backend.userState.getNotifications,
		backend.userState,
		[],
		Boolean(auth?.isAuthenticated),
		authQueryDeps,
		0, // staleTime: 0 to always refetch on mount
	);
	// Show total unread count (includes invites + local workflow notifications)
	const notificationCount =
		(notifications.data?.unread_count ?? 0) +
		(notifications.data?.invites_count ?? 0);

	const handleSignIn = async () => {
		if (!auth || isSigningIn || auth.activeNavigator) return;
		setIsSigningIn(true);
		try {
			await auth.signinRedirect({ url_state: currentRelativeUrl() });
		} catch (error) {
			console.error("[Login] signinRedirect failed:", error);
			toast.error(
				t("signInFailedTryAgain", "Could not sign in. Please try again."),
			);
		} finally {
			setIsSigningIn(false);
		}
	};

	if (!auth || auth.isLoading) return null;

	if (!auth.isAuthenticated) {
		const label = t("signIn", "Sign In");
		const disabled = isSigningIn || Boolean(auth.activeNavigator);
		return compact ? (
			<Button
				variant="ghost"
				size="icon"
				aria-label={label}
				title={label}
				disabled={disabled}
				onClick={handleSignIn}
			>
				<LogInIcon className="size-4" />
			</Button>
		) : (
			<SidebarMenuButton
				tooltip={label}
				disabled={disabled}
				onClick={handleSignIn}
			>
				<LogInIcon className="size-4" />
				<span>{label}</span>
			</SidebarMenuButton>
		);
	}

	return (
		<AccountMenu
			compact={compact}
			isMobile={isMobile}
			displayName={displayName}
			email={email}
			avatar={auth?.isAuthenticated ? info.data?.avatar : undefined}
			signedIn={Boolean(auth?.isAuthenticated)}
			notificationCount={notificationCount}
			showUpgrade={!info.data?.tier || info.data.tier.toUpperCase() === "FREE"}
			developerMode={developerMode}
			showStatistics={false}
			onOpenBilling={
				profile.data
					? async () => {
							if (!profile.data) return;
							const urlRequest = await fetcher<{ url: string }>(
								profile.data,
								"user/billing",
								{ method: "GET" },
								auth,
							);
							window.open(urlRequest.url, "_blank", "noopener,noreferrer");
						}
					: undefined
			}
			onSignOut={async () => {
				await clearPageSurfaceCache();
				clearStoredPat();
				await auth?.signoutRedirect();
			}}
			onSignIn={handleSignIn}
		/>
	);
}

function Flows() {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const router = useClientRouter();
	const pathname = usePathname();
	const params = useSearchParams();
	const openBoards = useInvoke(
		backend.boardState.getOpenBoards,
		backend.boardState,
		[],
	);

	if ((openBoards.data?.length ?? 0) <= 0) return null;

	return (
		<SidebarGroup>
			<SidebarGroupLabel>{t("flows", "Flows")}</SidebarGroupLabel>
			<SidebarMenu>
				<Collapsible
					asChild
					defaultOpen={localStorage.getItem("sidebar:flows") === "open"}
					onOpenChange={(open) => {
						localStorage.setItem("sidebar:flows", open ? "open" : "closed");
					}}
					className="group/collapsible"
				>
					<SidebarMenuItem>
						<CollapsibleTrigger asChild>
							<MotionSidebarMenuButton
								isActive={pathname.startsWith("/flow")}
								tooltip={t("flows", "Flows")}
								initial="initial"
								whileHover="hover"
								onClick={() => {
									const firstBoard = openBoards.data?.[0];
									if (firstBoard)
										router.push(
											`/flow?id=${firstBoard[1]}&app=${firstBoard[0]}`,
										);
								}}
							>
								<motion.div variants={iconVariants}>
									<AnimatedFlowsIcon />
								</motion.div>
								<span>{t("openFlows", "Open Flows")}</span>
								<ChevronRight className="ml-auto transition-transform duration-200 group-data-[state=open]/collapsible:rotate-90" />
							</MotionSidebarMenuButton>
						</CollapsibleTrigger>
						<CollapsibleContent>
							<SidebarMenuSub>
								{openBoards.data?.map(([appId, boardId, boardName]) => (
									<SidebarMenuSubItem
										key={boardId}
										{...appDenProps({
											kind: "board",
											appId,
											id: boardId,
											label: boardName,
										})}
									>
										<SidebarMenuSubButton
											asChild
											isActive={
												pathname === "/flow" && params.get("id") === boardId
											}
										>
											<Link
												href={`/flow?id=${boardId}&app=${appId}`}
												aria-current={
													pathname === "/flow" && params.get("id") === boardId
														? "page"
														: undefined
												}
											>
												<span>{boardName}</span>
											</Link>
										</SidebarMenuSubButton>
									</SidebarMenuSubItem>
								))}
							</SidebarMenuSub>
						</CollapsibleContent>
					</SidebarMenuItem>
				</Collapsible>
			</SidebarMenu>
		</SidebarGroup>
	);
}
