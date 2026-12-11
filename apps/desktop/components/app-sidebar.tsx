"use client";

import {
	AlertDialog,
	AlertDialogAction,
	AlertDialogCancel,
	AlertDialogContent,
	AlertDialogDescription,
	AlertDialogFooter,
	AlertDialogHeader,
	AlertDialogTitle,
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
	clearStoredPat,
	guideTargetForNav,
	useBackend,
	useBackendReady,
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
import { BotsNavBadge } from "@flow-like/flow-like-ui/components/global-chat/bots-nav-badge";
import { ImportHubProfileDialog } from "@flow-like/flow-like-ui/components/profile-templates";
import { ProfileAvatar } from "@flow-like/flow-like-ui/components/profile/profile-avatar";
import {
	flushCachedProfileDraft,
	forgetCachedProfileDraft,
	workspaceProfileDraftScope,
} from "@flow-like/flow-like-ui/components/settings/profile/profile-draft";
import { appDenProps } from "@flow-like/flow-like-ui/lib/bot-den/app-targets";
import { ownsWindowChrome } from "@flow-like/flow-like-ui/lib/chrome-route";
import {
	useClientHref,
	useClientRouter,
} from "@flow-like/flow-like-ui/lib/client-navigation";
import { clearPageSurfaceCache } from "@flow-like/flow-like-ui/lib/page-surface-cache";
import { isUsePathname } from "@flow-like/flow-like-ui/lib/use-route-url";
import type { ISettingsProfile } from "@flow-like/flow-like-ui/types";
import { useTranslation } from "@flow-like/locales";
import { createId } from "@paralleldrive/cuid2";
import { invoke } from "@tauri-apps/api/core";
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { fetch as tauriFetch } from "@tauri-apps/plugin-http";
import { openUrl } from "@tauri-apps/plugin-opener";
import { motion } from "framer-motion";
import {
	Check,
	ChevronRight,
	ChevronsUpDown,
	Download,
	Edit3Icon,
	type LucideIcon,
	Plus,
	SidebarOpenIcon,
	Trash2Icon,
} from "lucide-react";
import { useTheme } from "next-themes";
import NextLink from "next/link";
import { usePathname, useSearchParams } from "next/navigation";
import {
	type ComponentProps,
	type ComponentType,
	useCallback,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useAuth } from "react-oidc-context";
import { toast } from "sonner";
import { fetcher } from "../lib/api";
import { appsDB } from "../lib/apps-db";
import { isIosTauriRuntime } from "../lib/platform";
import { CreateProfileDialog } from "./add-profile";
import { MobileBottomNav } from "./mobile-bottom-nav";
import { Shortcuts } from "./shortcuts";
import { useTauriInvoke } from "./useInvoke";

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
				<main className="w-full h-vvh flex flex-col overflow-hidden pt-safe">
					<MobileHeaderProvider>
						<MobileHeader showSidebarTrigger={false} />
						<SidebarInset className="relative flex flex-col flex-1 min-h-0 h-full overflow-hidden">
							<FlowBackground className="flex flex-col flex-1 min-h-0 h-full">
								{children}
							</FlowBackground>
						</SidebarInset>
						<MobileBottomNav />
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
 * costing no layout space, and it is the only menu a phone has.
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

function IOSQuickMenuTrigger() {
	const { t } = useTranslation("common");
	const { isMobile, openMobile, toggleSidebar } = useSidebar();
	const touchStartRef = useRef<{ x: number; y: number } | null>(null);

	const [isIosTauri, setIsIosTauri] = useState(false);
	useEffect(() => {
		setIsIosTauri(isIosTauriRuntime());
	}, []);

	useEffect(() => {
		if (!isIosTauri || !isMobile) return;

		const onTouchStart = (event: TouchEvent) => {
			const t = event.changedTouches[0];
			if (!t) return;
			touchStartRef.current = { x: t.clientX, y: t.clientY };
		};

		const onTouchEnd = (event: TouchEvent) => {
			if (openMobile) return;
			const start = touchStartRef.current;
			const t = event.changedTouches[0];
			if (!start || !t) return;

			const dx = t.clientX - start.x;
			const dy = Math.abs(t.clientY - start.y);

			// Left-edge swipe opens the menu if the header button is hard to tap.
			if (start.x <= 24 && dx > 40 && dy < 30) {
				toggleSidebar();
			}
		};

		window.addEventListener("touchstart", onTouchStart, { passive: true });
		window.addEventListener("touchend", onTouchEnd, { passive: true });

		return () => {
			window.removeEventListener("touchstart", onTouchStart);
			window.removeEventListener("touchend", onTouchEnd);
		};
	}, [isIosTauri, isMobile, openMobile, toggleSidebar]);

	if (!isIosTauri || !isMobile || openMobile) return null;

	return (
		<div
			className="md:hidden fixed left-3 z-70"
			style={{ top: "calc(var(--fl-safe-top, 0px) + 10px)" }}
		>
			<Button
				size="icon"
				variant="outline"
				className="h-10 w-10 rounded-lg shadow-lg bg-card/95 backdrop-blur supports-backdrop-filter:bg-background/70"
				onClick={toggleSidebar}
				onTouchStart={(event) => {
					event.stopPropagation();
				}}
				aria-label={t("openMenu", "Open menu")}
			>
				<SidebarOpenIcon className="h-4 w-4" />
			</Button>
		</div>
	);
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

					<Link href="/settings">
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
					</Link>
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
	const [createProfile, setCreateProfile] = useState<boolean>(false);
	const [importProfile, setImportProfile] = useState<boolean>(false);
	const auth = useAuth();
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	const { isMobile } = useSidebar();
	const profiles = useTauriInvoke<Record<string, ISettingsProfile>>(
		"get_profiles",
		{},
	);
	const currentProfile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);

	const handleProfileChange = useCallback(
		async (id: string) => {
			if (id !== "")
				await invoke("set_current_profile", {
					profileId: id,
				});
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
		[backend, invalidate],
	);

	const handleCreateProfile = useCallback(
		async (profile: ISettingsProfile) => {
			await invoke("upsert_profile", { profile });
			await profiles.refetch();
			await invalidate(backend.userState.getProfile, []);
			await currentProfile.refetch();
			if (profile.hub_profile.id)
				await handleProfileChange(profile.hub_profile.id);
		},
		[
			backend,
			invalidate,
			profiles.refetch,
			currentProfile.refetch,
			handleProfileChange,
		],
	);

	const [deleteTarget, setDeleteTarget] = useState<{
		id: string;
		name: string;
	} | null>(null);
	const [isDeleting, setIsDeleting] = useState(false);
	const deleteBusy = useRef(false);

	const handleDeleteProfile = useCallback(
		(profileId: string, profileName: string, e: React.MouseEvent) => {
			e.stopPropagation();
			e.preventDefault();
			const profileCount = Object.keys(profiles.data ?? {}).length;
			if (profileCount <= 1) {
				toast.error("Cannot delete your only profile");
				return;
			}
			setDeleteTarget({ id: profileId, name: profileName });
		},
		[profiles],
	);

	const confirmDeleteProfile = useCallback(async () => {
		if (!deleteTarget || deleteBusy.current) return;
		deleteBusy.current = true;
		setIsDeleting(true);
		try {
			const targetProfile = profiles.data?.[deleteTarget.id]?.hub_profile;
			if (!targetProfile)
				throw new Error("Profile not found. Reload and try again.");
			const draftScope = workspaceProfileDraftScope(
				"desktop",
				auth.user?.profile.sub,
				process.env.NEXT_PUBLIC_API_URL ??
					targetProfile.hub ??
					auth.user?.profile.iss,
			);
			await flushCachedProfileDraft(draftScope, deleteTarget.id);
			if (auth.isAuthenticated && !auth.user?.access_token)
				throw new Error("Sign in again before deleting a synced profile.");
			// Delete from server if authenticated
			if (auth.isAuthenticated && auth.user?.access_token) {
				try {
					const profile = profiles.data?.[deleteTarget.id]?.hub_profile;
					if (!profile)
						throw new Error("Profile not found. Reload and try again.");
					const baseUrl =
						process.env.NEXT_PUBLIC_API_URL ??
						profile.hub ??
						"api.flow-like.com";
					const protocol = profile.secure === false ? "http" : "https";
					const apiBase = (
						baseUrl.startsWith("http") ? baseUrl : `${protocol}://${baseUrl}`
					).replace(/\/+$/, "");

					const response = await tauriFetch(
						`${apiBase}/api/v1/profile/${encodeURIComponent(deleteTarget.id)}`,
						{
							method: "DELETE",
							headers: {
								Authorization: `Bearer ${auth.user.access_token}`,
							},
						},
					);
					if (!response.ok && response.status !== 404) {
						const message = await response.text().catch(() => "");
						throw new Error(
							message ||
								t(
									"failedToDeleteProfileStatus",
									"Failed to delete profile: {{status}}",
									{ status: response.status },
								),
						);
					}
				} catch (err) {
					console.warn("[ProfileDelete] Server delete error:", err);
					throw err;
				}
			}

			await invoke("delete_profile", { profileId: deleteTarget.id });
			forgetCachedProfileDraft(draftScope, deleteTarget.id);
			await appsDB.shortcuts
				.where("profileId")
				.equals(deleteTarget.id)
				.delete();
			toast.success(
				auth.isAuthenticated
					? "Profile deleted"
					: "Profile removed from this device",
			);
			setDeleteTarget(null);
			await profiles.refetch();
			await invalidate(backend.userState.getProfile, []);
			await invalidate(backend.userState.getSettingsProfile, []);
		} catch (err) {
			toast.error(`${err}`);
		} finally {
			deleteBusy.current = false;
			setIsDeleting(false);
		}
	}, [deleteTarget, profiles, invalidate, backend.userState, auth, t]);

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
							{t("profiles", "Profiles")}
						</DropdownMenuLabel>
						{profiles.data &&
							Object.values(profiles.data).map((profile, index) => {
								const isActive =
									profile.hub_profile.id ===
									currentProfile.data?.hub_profile.id;
								return (
									<DropdownMenuItem
										key={profile.hub_profile.id}
										onClick={async () => {
											if (profile.hub_profile.id)
												handleProfileChange(profile.hub_profile.id);
										}}
										className="group gap-2 p-2"
									>
										<div className="flex size-6 items-center justify-center rounded-sm">
											<ProfileAvatar
												className="h-8 w-8 rounded-sm"
												profile={profile.hub_profile}
											/>
										</div>
										<span className="flex-1 truncate">
											{profile.hub_profile.name}
										</span>
										{isActive && (
											<Check className="size-4 text-primary shrink-0" />
										)}
										{!isActive &&
											Object.keys(profiles.data ?? {}).length > 1 && (
												<button
													type="button"
													aria-label={`${auth.isAuthenticated ? "Delete" : "Remove"} ${profile.hub_profile.name ?? "profile"}`}
													className="text-muted-foreground/40 hover:text-destructive hover:bg-destructive/10 transition-colors p-2 rounded shrink-0 extend-touch-target"
													onClick={(e) =>
														handleDeleteProfile(
															profile.hub_profile.id ?? "",
															profile.hub_profile.name ?? "Profile",
															e,
														)
													}
												>
													<Trash2Icon className="size-3.5" />
												</button>
											)}
										<DropdownMenuShortcut>⌘{index + 1}</DropdownMenuShortcut>
									</DropdownMenuItem>
								);
							})}
						<DropdownMenuSeparator />
						<DropdownMenuItem
							className="gap-2 p-2"
							onClick={() => setCreateProfile(true)}
						>
							<div className="flex size-6 items-center justify-center rounded-md border bg-background">
								<Plus className="size-4" />
							</div>
							<div className="font-medium text-muted-foreground">
								{t("addProfile", "Add profile")}
							</div>
						</DropdownMenuItem>
						<DropdownMenuItem
							className="gap-2 p-2"
							onClick={() => setImportProfile(true)}
						>
							<div className="flex size-6 items-center justify-center rounded-md border bg-background">
								<Download className="size-4" />
							</div>
							<div className="font-medium text-muted-foreground">
								{t("importHubProfile", "Import hub profile")}
							</div>
						</DropdownMenuItem>
						<Link href="/settings/profiles">
							<DropdownMenuItem className="gap-2 p-2">
								<div className="flex size-6 items-center justify-center rounded-md border bg-background">
									<Edit3Icon className="size-4" />
								</div>
								<div className="font-medium text-muted-foreground">
									{t("editProfile", "Edit profile")}
								</div>
							</DropdownMenuItem>
						</Link>
					</DropdownMenuContent>
				</DropdownMenu>
			</SidebarMenuItem>
			<CreateProfileDialog
				open={createProfile}
				setOpen={setCreateProfile}
				onCreate={handleCreateProfile}
			/>
			<ImportHubProfileDialog
				open={importProfile}
				onOpenChange={setImportProfile}
				allowCustomHub={!process.env.NEXT_PUBLIC_API_URL}
				defaultHub={
					process.env.NEXT_PUBLIC_API_URL ??
					currentProfile.data?.hub_profile.hub ??
					"https://api.flow-like.com"
				}
				onImported={async (result) => {
					await profiles.refetch();
					await invalidate(backend.userState.getProfile, []);
					await invalidate(backend.userState.getAllSettingsProfiles, []);
					await currentProfile.refetch();
					if (result.profile.id) {
						await handleProfileChange(result.profile.id);
					}
					if (backend.botState?.listBots) {
						await invalidate(backend.botState.listBots, []);
					}
				}}
			/>
			<AlertDialog
				open={!!deleteTarget}
				onOpenChange={(open) => {
					if (!open && !isDeleting) setDeleteTarget(null);
				}}
			>
				<AlertDialogContent>
					<AlertDialogHeader>
						<AlertDialogTitle>
							{auth.isAuthenticated
								? t("deleteProfile", "Delete profile")
								: t("removeFromDevice", "Remove from this device")}
						</AlertDialogTitle>
						<AlertDialogDescription>
							{auth.isAuthenticated
								? `Delete ${deleteTarget?.name} from this account and its synced devices? Your apps remain in your library.`
								: `Remove ${deleteTarget?.name} from this device? Cloud copies remain and may return when you sign in. Sign in first to delete it from synced devices.`}
						</AlertDialogDescription>
					</AlertDialogHeader>
					<AlertDialogFooter>
						<AlertDialogCancel disabled={isDeleting}>
							{t("cancel", "Cancel")}
						</AlertDialogCancel>
						<AlertDialogAction
							onClick={(event) => {
								event.preventDefault();
								void confirmDeleteProfile();
							}}
							disabled={isDeleting}
							className="bg-destructive text-destructive-foreground hover:bg-destructive/90"
						>
							{isDeleting
								? "Removing…"
								: auth.isAuthenticated
									? "Delete profile"
									: "Remove from this device"}
						</AlertDialogAction>
					</AlertDialogFooter>
				</AlertDialogContent>
			</AlertDialog>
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

function Link({ href, onClick, ...props }: ComponentProps<typeof NextLink>) {
	const resolveHref = useClientHref();
	const router = useClientRouter();
	const destination = typeof href === "string" ? resolveHref(href) : href;
	const usePath =
		typeof destination === "string" &&
		isUsePathname(destination.split(/[?#]/, 1)[0]);
	return (
		<NextLink
			{...props}
			href={destination}
			prefetch={usePath ? false : props.prefetch}
			onClick={(event) => {
				onClick?.(event);
				if (
					!usePath ||
					event.defaultPrevented ||
					event.button !== 0 ||
					event.metaKey ||
					event.ctrlKey ||
					event.shiftKey ||
					event.altKey ||
					(props.target && props.target !== "_self")
				)
					return;
				event.preventDefault();
				router.push(destination as string);
			}}
		/>
	);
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
	if (isWithinPath(pathname, itemPath)) return true;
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
				<BotsNavBadge className="pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 group-data-[collapsible=icon]:right-0 group-data-[collapsible=icon]:top-0 group-data-[collapsible=icon]:translate-y-0" />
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
	const clientHref = useClientHref();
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
						onMouseDown={async (e) => {
							if (e.button === 1) {
								e.preventDefault();
								try {
									const parsed = new URL(
										clientHref(item.url),
										window.location.href,
									);
									const current = new URL(window.location.href);
									const resolvedUrl =
										parsed.protocol === current.protocol &&
										parsed.host === current.host &&
										parsed.username === current.username &&
										parsed.password === current.password
											? `${parsed.pathname}${parsed.search}${parsed.hash}`
											: parsed.toString();
									const webview = new WebviewWindow(`sidebar-${createId()}`, {
										url: resolvedUrl,
										title: item.title,
										focus: true,
										resizable: true,
										maximized: false,
										width: 1200,
										height: 800,
									});
									webview.once("tauri://error", (error) => {
										console.error("Failed to open new window:", error);
									});
								} catch (error) {
									console.error("Failed to open new window:", error);
								}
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
							<SidebarMenuSubItem key={subItem.url}>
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
	const auth = useAuth();
	const router = useClientRouter();
	const pathname = usePathname();
	const { open } = useSidebar();
	const { developerMode } = useDeveloperMode();
	const hasAccessToken = Boolean(auth?.user?.access_token);
	const info = useInvoke(
		backend.userState.getInfo,
		backend.userState,
		[],
		hasAccessToken,
		[auth?.user?.profile?.sub, hasAccessToken],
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
									key={item.url}
									item={item}
									pathname={pathname}
									sidebarOpen={open}
									onNavigate={router.push}
								/>
							) : (
								<NavEntry key={item.url} item={item} pathname={pathname} />
							),
						)}
				</SidebarMenu>
			</SidebarGroup>
			{developerMode && (
				<SidebarGroup>
					<SidebarGroupLabel>
						{t("development", "Development")}
					</SidebarGroupLabel>
					<SidebarMenu>
						{devItems.map((item) =>
							item.items && item.items.length > 0 ? (
								<NavCollapsible
									key={item.url}
									item={item}
									pathname={pathname}
									sidebarOpen={open}
									onNavigate={router.push}
								/>
							) : (
								<NavEntry key={item.url} item={item} pathname={pathname} />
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
										key={item.url}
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
									<SidebarMenuItem key={item.url}>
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
	const backendReady = useBackendReady();
	const { developerMode } = useDeveloperMode();
	const hasAccessToken = Boolean(auth?.user?.access_token);
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
		Boolean(auth?.isAuthenticated),
		[auth?.user?.profile?.sub, auth?.isAuthenticated],
	);
	const info = useInvoke(
		backend.userState.getInfo,
		backend.userState,
		[],
		hasAccessToken,
		[auth?.user?.profile?.sub, hasAccessToken],
	);

	const displayName: string = useMemo(
		() =>
			userDisplayName(
				auth?.isAuthenticated ? info.data : undefined,
				t("offline", "Offline"),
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
		// getNotifications returns local counts offline, so it stays enabled while
		// signed out - but not against the prerender placeholder backend, whose
		// states throw for every call.
		backendReady,
		[auth?.user?.profile?.sub, auth?.isAuthenticated],
		0, // staleTime: 0 to always refetch on mount
	);
	// Show total unread count (includes invites + local workflow notifications)
	const notificationCount =
		(notifications.data?.unread_count ?? 0) +
		(notifications.data?.invites_count ?? 0);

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
			showStatistics={true}
			onOpenBilling={
				profile.data
					? async () => {
							if (!profile.data) return;
							try {
								const urlRequest = await fetcher<{ url: string }>(
									profile.data,
									"user/billing",
									{ method: "GET" },
									auth,
								);
								await openUrl(urlRequest.url);
							} catch (err) {
								toast.error(`${err}`);
							}
						}
					: undefined
			}
			onSignOut={async () => {
				await clearPageSurfaceCache();
				clearStoredPat();
				await auth?.signoutRedirect();
			}}
			onSignIn={async () => {
				try {
					await auth?.signinRedirect();
				} catch (error) {
					console.error("Sign-in failed:", error);
				}
			}}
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
