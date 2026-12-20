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
	Button,
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuSeparator,
	DropdownMenuShortcut,
	DropdownMenuTrigger,
	FlowBackground,
	IBitTypes,
	MobileHeaderProvider,
	SidebarInset,
	SidebarProvider,
	clearStoredPat,
	useBackend,
	useBackendReady,
	useInvalidateInvoke,
	useInvoke,
	useSidebar,
	userDisplayName,
} from "@flow-like/flow-like-ui";
import { AccountMenu } from "@flow-like/flow-like-ui/components/account/account-menu";
import { AccountMenuProvider } from "@flow-like/flow-like-ui/components/account/account-menu-context";
import { UsernamePrompt } from "@flow-like/flow-like-ui/components/account/username-prompt";
import { PhoneHeader } from "@flow-like/flow-like-ui/components/app-shell/mobile/phone-header";
import { PhoneTabs } from "@flow-like/flow-like-ui/components/app-shell/mobile/phone-tabs";
import { usePinnedSection } from "@flow-like/flow-like-ui/components/app-shell/pinned-section";
import { WorkspaceSwitcherTrigger } from "@flow-like/flow-like-ui/components/app-shell/shell-header";
import { ShellLink } from "@flow-like/flow-like-ui/components/app-shell/shell-link";
import { ShellSidebar } from "@flow-like/flow-like-ui/components/app-shell/shell-sidebar";
import { ImportHubProfileDialog } from "@flow-like/flow-like-ui/components/profile-templates";
import { ProfileAvatar } from "@flow-like/flow-like-ui/components/profile/profile-avatar";
import {
	flushCachedProfileDraft,
	forgetCachedProfileDraft,
	workspaceProfileDraftScope,
} from "@flow-like/flow-like-ui/components/settings/profile/profile-draft";
import { ownsWindowChrome } from "@flow-like/flow-like-ui/lib/chrome-route";
import { clearPageSurfaceCache } from "@flow-like/flow-like-ui/lib/page-surface-cache";
import { userHandle } from "@flow-like/flow-like-ui/lib/user-display";
import type { ISettingsProfile } from "@flow-like/flow-like-ui/types";
import { useTranslation } from "@flow-like/locales";
import { invoke } from "@tauri-apps/api/core";
import { fetch as tauriFetch } from "@tauri-apps/plugin-http";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
	Check,
	Download,
	Edit3Icon,
	Plus,
	SidebarOpenIcon,
	Trash2Icon,
} from "lucide-react";
import { usePathname } from "next/navigation";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useAuth } from "react-oidc-context";
import { toast } from "sonner";
import { fetcher } from "../lib/api";
import { appsDB } from "../lib/apps-db";
import { isIosTauriRuntime } from "../lib/platform";
import { CreateProfileDialog } from "./add-profile";
import { Shortcuts, useCreateFlowProject } from "./shortcuts";
import { useTauriInvoke } from "./useInvoke";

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
						<PhoneHeader />
						<SidebarInset className="relative flex flex-col flex-1 min-h-0 h-full overflow-hidden">
							<FlowBackground className="flex flex-col flex-1 min-h-0 h-full">
								{children}
							</FlowBackground>
						</SidebarInset>
						<PhoneTabs />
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

function useAccountInfo() {
	const auth = useAuth();
	const backend = useBackend();
	const hasAccessToken = Boolean(auth?.user?.access_token);
	return useInvoke(
		backend.userState.getInfo,
		backend.userState,
		[],
		hasAccessToken,
		[auth?.user?.profile?.sub, hasAccessToken],
	);
}

function PinnedShortcuts() {
	const slot = usePinnedSection();
	return <Shortcuts {...slot} />;
}

function InnerSidebar() {
	const auth = useAuth();
	const createFlowProject = useCreateFlowProject();

	return (
		<ShellSidebar
			switcher={<Profiles />}
			pinned={<PinnedShortcuts />}
			account={<NavUser />}
			signedIn={Boolean(auth?.isAuthenticated)}
			onCreateProject={createFlowProject}
		/>
	);
}

function Profiles() {
	const { t } = useTranslation("common");
	const [createProfile, setCreateProfile] = useState<boolean>(false);
	const [importProfile, setImportProfile] = useState<boolean>(false);
	const auth = useAuth();
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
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
		<>
			<DropdownMenu>
				<DropdownMenuTrigger asChild>
					<WorkspaceSwitcherTrigger
						profile={currentProfile.data?.hub_profile}
						name={currentProfile.data?.hub_profile.name}
					/>
				</DropdownMenuTrigger>
				<DropdownMenuContent
					className="w-64 rounded-lg"
					align="start"
					side="bottom"
					sideOffset={4}
				>
					<DropdownMenuLabel className="text-xs text-muted-foreground">
						{t("profiles", "Profiles")}
					</DropdownMenuLabel>
					{profiles.data &&
						Object.values(profiles.data).map((profile, index) => {
							const isActive =
								profile.hub_profile.id === currentProfile.data?.hub_profile.id;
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
									{!isActive && Object.keys(profiles.data ?? {}).length > 1 && (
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
					<DropdownMenuItem asChild className="gap-2 p-2">
						<ShellLink href="/settings/profiles">
							<div className="flex size-6 items-center justify-center rounded-md border bg-background">
								<Edit3Icon className="size-4" />
							</div>
							<div className="font-medium text-muted-foreground">
								{t("editProfile", "Edit profile")}
							</div>
						</ShellLink>
					</DropdownMenuItem>
				</DropdownMenuContent>
			</DropdownMenu>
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
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
		Boolean(auth?.isAuthenticated),
		[auth?.user?.profile?.sub, auth?.isAuthenticated],
	);
	const workspace = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);
	const info = useAccountInfo();
	const signedIn = Boolean(auth?.isAuthenticated);

	const displayName: string = useMemo(
		() =>
			userDisplayName(
				signedIn ? info.data : undefined,
				t("offline", "Offline"),
			),
		[info.data, signedIn, t],
	);

	const email: string = useMemo(() => {
		return signedIn
			? (info.data?.email ?? "")
			: t("flow:signedOut", "Signed out");
	}, [info.data, signedIn, t]);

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
			avatar={signedIn ? info.data?.avatar : undefined}
			handle={signedIn ? userHandle(info.data) : undefined}
			workspace={workspace.data?.hub_profile.name ?? undefined}
			tier={info.data?.tier}
			signedIn={signedIn}
			notificationCount={notificationCount}
			showUpgrade={!info.data?.tier || info.data.tier.toUpperCase() === "FREE"}
			showStatistics={true}
			showAdmin={signedIn && (info.data?.permission ?? 0) > 0}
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
