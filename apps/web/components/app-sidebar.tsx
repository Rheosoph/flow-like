"use client";
import {
	Button,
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
	IBitTypes,
	Input,
	Label,
	MobileHeaderProvider,
	SidebarInset,
	SidebarMenuButton,
	SidebarProvider,
	Textarea,
	clearStoredPat,
	useBackend,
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
import { ownsWindowChrome } from "@flow-like/flow-like-ui/lib/chrome-route";
import { clearPageSurfaceCache } from "@flow-like/flow-like-ui/lib/page-surface-cache";
import { userHandle } from "@flow-like/flow-like-ui/lib/user-display";
import { useTranslation } from "@flow-like/locales";
import { createId } from "@paralleldrive/cuid2";
import { Check, Download, Edit3Icon, LogInIcon, Plus } from "lucide-react";
import { usePathname } from "next/navigation";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useAuth } from "react-oidc-context";
import { toast } from "sonner";
import { accountQueryDeps } from "../lib/account-query";
import { fetcher } from "../lib/api";
import { getPublicApiUrl } from "../lib/public-config";
import { currentRelativeUrl } from "../lib/return-url";
import { Shortcuts, useCreateFlowProject } from "./shortcuts";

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
						<PhoneHeader />
						<SidebarInset className="relative flex flex-col flex-1 min-h-0 h-full overflow-hidden pb-safe">
							<FlowBackground className="flex flex-col flex-1 min-h-0">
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
 * costing no layout space, and `PhoneHeader`'s menu button is the only way to it.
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

function useAccountInfo() {
	const auth = useAuth();
	const backend = useBackend();
	return useInvoke(
		backend.userState.getInfo,
		backend.userState,
		[],
		Boolean(auth?.isAuthenticated),
		accountQueryDeps(backend.userState, auth),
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
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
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
						{t("profile", "Profile")}
					</DropdownMenuLabel>
					{profiles
						.filter(
							(profile) => profile.hub_profile.id && profile.hub_profile.name,
						)
						.map((profile, index) => {
							const isCurrentProfile =
								profile.hub_profile.id === currentProfile.data?.hub_profile.id;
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
										placeholder={t("shortDescription", "Short description...")}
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
	const [isSigningIn, setIsSigningIn] = useState(false);
	const authQueryDeps = accountQueryDeps(backend.userState, auth);
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
		Boolean(auth?.isAuthenticated),
		authQueryDeps,
	);
	const workspace = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
		Boolean(auth?.isAuthenticated),
		authQueryDeps,
	);
	const info = useAccountInfo();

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
			handle={userHandle(info.data)}
			workspace={workspace.data?.hub_profile.name ?? undefined}
			tier={info.data?.tier}
			signedIn={Boolean(auth?.isAuthenticated)}
			notificationCount={notificationCount}
			showUpgrade={!info.data?.tier || info.data.tier.toUpperCase() === "FREE"}
			showStatistics={false}
			showAdmin={(info.data?.permission ?? 0) > 0}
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
