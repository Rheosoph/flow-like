"use client";

import { useTranslation } from "@flow-like/locales";
import { useQueryClient } from "@tanstack/react-query";
import { AnimatePresence, motion } from "framer-motion";
import type { LucideIcon } from "lucide-react";
import {
	Bell,
	BellRing,
	Check,
	CheckCheck,
	ExternalLink,
	LoaderCircle,
	MailOpen,
	Package,
	RefreshCcw,
	Trash2,
	TriangleAlert,
	UserPlus,
	Workflow,
	X,
} from "lucide-react";
import { useRouter } from "next/navigation";
import { type ReactNode, useCallback, useState } from "react";
import { useAuth } from "react-oidc-context";
import { toast } from "sonner";
import {
	useInfiniteInvoke,
	useInvalidateInvoke,
	useInvoke,
} from "../../hooks/use-invoke";
import { addAppToProfile } from "../../lib/add-app-to-profile";
import { apiErrorMessage } from "../../lib/api-error";
import { formatRelativeTime } from "../../lib/date";
import { isMaintainer } from "../../lib/permission/wasm-package-permission";
import { asArray } from "../../lib/response-shape";
import type { PackageInvitation } from "../../lib/schema/wasm";
import { userDisplayName } from "../../lib/user-display";
import { cn } from "../../lib/utils";
import { useBackend } from "../../state/backend-state";
import type { IInvite, INotification } from "../../state/backend-state/types";
import {
	BotNotificationAvatar,
	notificationBotId,
} from "../notifications/bot-notification-avatar";
import { NotificationIcon } from "../notifications/notification-icon";
import {
	Badge,
	Button,
	Skeleton,
	Tabs,
	TabsContent,
	TabsList,
	TabsTrigger,
} from "../ui";

type NotificationsTab = "all" | "invitations" | "notifications";

export function NotificationsPageScreen() {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const auth = useAuth();
	const invalidate = useInvalidateInvoke();
	const queryClient = useQueryClient();
	const [activeTab, setActiveTab] = useState<NotificationsTab>("all");
	const authQueryDeps = [auth?.user?.profile?.sub, auth?.isAuthenticated];

	const invitationsQuery = useInfiniteInvoke(
		backend.teamState.getInvites,
		backend.teamState,
		[],
		50,
		Boolean(auth?.isAuthenticated),
		authQueryDeps,
		0,
	);
	const invitations: IInvite[] = asArray(invitationsQuery.data?.pages).flatMap(
		(page) => asArray(page),
	);
	const packageInvitationsQuery = useInvoke(
		backend.registryState.listMyInvitations,
		backend.registryState,
		[],
		Boolean(auth?.isAuthenticated),
		authQueryDeps,
		0,
	);
	const packageInvitations = asArray(packageInvitationsQuery.data);
	const invitationCount = invitations.length + packageInvitations.length;

	const notificationsQuery = useInfiniteInvoke(
		backend.userState.listNotifications,
		backend.userState,
		// [unreadOnly, notificationType]; the hook appends offset and limit. The
		// inbox shows every kind, so the kind slot is held open.
		[false, undefined],
		50,
		true,
		authQueryDeps,
		0,
	);
	const notifications: INotification[] = asArray(
		notificationsQuery.data?.pages,
	).flatMap((page) => asArray(page));

	const isInvitationsBootLoading =
		Boolean(auth?.isAuthenticated) &&
		((!invitationsQuery.data && invitationsQuery.isLoading) ||
			(!packageInvitationsQuery.data && packageInvitationsQuery.isLoading));
	const isNotificationsBootLoading =
		!notificationsQuery.data && notificationsQuery.isLoading;
	const isSummaryLoading =
		invitationCount + notifications.length === 0 &&
		(Boolean(auth?.isLoading) ||
			isInvitationsBootLoading ||
			isNotificationsBootLoading);
	const isRefreshing =
		!isSummaryLoading &&
		(notificationsQuery.isFetching ||
			invitationsQuery.isFetching ||
			packageInvitationsQuery.isFetching);
	const isFetchingMore =
		notificationsQuery.isFetchingNextPage ||
		invitationsQuery.isFetchingNextPage;
	const hasInvitationLoadError =
		Boolean(auth?.isAuthenticated) &&
		(invitationsQuery.isError || packageInvitationsQuery.isError);
	const hasLoadError = notificationsQuery.isError || hasInvitationLoadError;

	const totalCount = invitationCount + notifications.length;
	const unreadCount = notifications.filter(
		(notification) => !notification.read,
	).length;
	const subtitle = isSummaryLoading
		? t("loadingActivityAndInvitations", "Loading activity and invitations...")
		: totalCount > 0
			? t(
					"lengthInvitationvalLength2WorkflowNotificationval2",
					"{{length}} invitation{{val}}, {{length2}} workflow notification{{val2}}",
					{
						length: invitationCount,
						val: invitationCount !== 1 ? "s" : "",
						length2: notifications.length,
						val2: notifications.length !== 1 ? "s" : "",
					},
				)
			: t(
					"newActivityAndInvitationsWillAppearHere",
					"You are caught up. New activity and invitations will appear here.",
				);

	const handleRefresh = useCallback(async () => {
		await Promise.allSettled([
			notificationsQuery.refetch(),
			invalidate(backend.userState.getNotifications, []),
			auth?.isAuthenticated
				? invitationsQuery.refetch()
				: Promise.resolve(undefined),
			auth?.isAuthenticated
				? packageInvitationsQuery.refetch()
				: Promise.resolve(undefined),
		]);
	}, [
		auth?.isAuthenticated,
		backend.userState,
		invalidate,
		invitationsQuery,
		notificationsQuery,
		packageInvitationsQuery,
	]);

	const syncOverview = useCallback(async () => {
		await invalidate(backend.userState.getNotifications, []);
	}, [backend.userState, invalidate]);

	const handleInviteAction = useCallback(
		async (id: string, action: "accept" | "decline") => {
			try {
				if (action === "accept") {
					await backend.teamState.acceptInvite(id);
					const appId = invitationsQuery.data?.pages
						.flat()
						.find((invite) => invite.id === id)?.app_id;
					if (appId) {
						await addAppToProfile(backend, appId);
						await Promise.all([
							invalidate(backend.userState.getSettingsProfile, []),
							invalidate(backend.appState.getApps, []),
						]);
					}
				} else {
					await backend.teamState.rejectInvite(id);
				}
				await Promise.all([invitationsQuery.refetch(), syncOverview()]);
			} catch (error) {
				console.error(`Failed to ${action} invite:`, error);
				toast.error(
					apiErrorMessage(
						error,
						t(
							"failedToActionInvitePleaseTryAgainLater",
							"Failed to {{action}} invite. Please try again later.",
							{ action },
						),
					),
				);
				// Re-sync so an invite that is already gone (revoked, app deleted,
				// or accepted elsewhere) drops off the list instead of lingering.
				await Promise.allSettled([invitationsQuery.refetch(), syncOverview()]);
			}
		},
		[backend, invalidate, invitationsQuery, syncOverview, t],
	);

	const handlePackageInviteAction = useCallback(
		async (id: string, action: "accept" | "decline") => {
			try {
				if (action === "accept") {
					await backend.registryState.acceptInvitation(id);
					const packageId = packageInvitations.find(
						(invite) => invite.id === id,
					)?.packageId;
					await Promise.allSettled([
						queryClient.invalidateQueries({ queryKey: ["registry-library"] }),
						queryClient.invalidateQueries({
							queryKey: ["mine-registry-maintained"],
						}),
						...(packageId
							? [
									queryClient.invalidateQueries({
										queryKey: ["registry-package", packageId],
									}),
								]
							: []),
					]);
				} else {
					await backend.registryState.rejectInvitation(id);
				}
			} catch (error) {
				toast.error(
					apiErrorMessage(
						error,
						t(
							"failedToActionPackageInvitation",
							"Failed to {{action}} package invitation. Please try again.",
							{ action },
						),
					),
				);
			} finally {
				await Promise.allSettled([
					packageInvitationsQuery.refetch(),
					syncOverview(),
				]);
			}
		},
		[
			backend.registryState,
			packageInvitations,
			packageInvitationsQuery,
			queryClient,
			syncOverview,
			t,
		],
	);

	const handleMarkAsRead = useCallback(
		async (id: string, refresh = true) => {
			try {
				await backend.userState.markNotificationRead(id);
			} catch (error) {
				console.error("Failed to mark notification as read:", error);
				toast.error("Failed to mark notification as read");
				return false;
			}

			if (refresh) {
				await Promise.allSettled([
					notificationsQuery.refetch(),
					syncOverview(),
				]);
			} else {
				void syncOverview().catch((error) => {
					console.error("Failed to refresh notification overview:", error);
				});
			}

			return true;
		},
		[backend, notificationsQuery, syncOverview],
	);

	const handleDeleteNotification = useCallback(
		async (id: string) => {
			try {
				await backend.userState.deleteNotification(id);
				await Promise.all([notificationsQuery.refetch(), syncOverview()]);
				toast.success("Notification deleted");
			} catch (error) {
				console.error("Failed to delete notification:", error);
				toast.error("Failed to delete notification");
			}
		},
		[backend, notificationsQuery, syncOverview],
	);

	const handleMarkAllAsRead = useCallback(async () => {
		try {
			const count = await backend.userState.markAllNotificationsRead();
			await Promise.all([notificationsQuery.refetch(), syncOverview()]);
			toast.success(
				t(
					"markedCountNotificationvalAsRead",
					"Marked {{count}} notifications as read",
					{ count, defaultValue_one: "Marked {{count}} notification as read" },
				),
			);
		} catch (error) {
			console.error("Failed to mark all as read:", error);
			toast.error("Failed to mark all as read");
		}
	}, [backend, notificationsQuery, syncOverview, t]);

	const showAllSkeleton =
		totalCount === 0 &&
		(isNotificationsBootLoading || isInvitationsBootLoading);
	const showInvitationsSkeleton =
		invitationCount === 0 && isInvitationsBootLoading;
	const showNotificationsSkeleton =
		notifications.length === 0 && isNotificationsBootLoading;

	return (
		<main className="relative flex min-h-0 flex-1 overflow-hidden">
			<div className="absolute inset-0 bg-[radial-gradient(ellipse_at_top,hsl(var(--primary)/0.06),transparent_52%)]" />
			<div className="absolute inset-0 bg-grid-pattern opacity-[0.03]" />

			<div className="relative mx-auto flex min-h-0 w-full max-w-5xl flex-1 flex-col gap-4 px-4 py-4 sm:px-6 sm:py-5 lg:px-8">
				<motion.section
					initial={{ opacity: 0, y: -12 }}
					animate={{ opacity: 1, y: 0 }}
					transition={{ duration: 0.3 }}
					className="relative overflow-hidden rounded-2xl border border-border/60 bg-background/80 px-5 py-4 shadow-sm backdrop-blur-xl sm:px-6"
				>
					<div className="absolute inset-0 bg-[radial-gradient(ellipse_at_top_left,hsl(var(--primary)/0.08),transparent_50%)]" />

					<div className="relative flex flex-col gap-4 sm:flex-row sm:items-center sm:justify-between">
						<div className="flex items-center gap-3">
							<div className="relative flex size-10 shrink-0 items-center justify-center rounded-xl border border-primary/20 bg-background/85 shadow-sm">
								<BellRing className="size-5 text-primary" />
								{unreadCount > 0 && (
									<span className="absolute -top-1 -right-1 flex min-w-4 items-center justify-center rounded-full bg-primary px-1 py-px text-[9px] font-semibold text-primary-foreground shadow-sm">
										{unreadCount > 9 ? "9+" : unreadCount}
									</span>
								)}
							</div>

							<div>
								<div className="flex items-center gap-2">
									<h1 className="text-xl font-semibold tracking-tight text-foreground">
										{t("notifications", "Notifications")}
									</h1>
									{isRefreshing && (
										<LoaderCircle className="size-3.5 animate-spin text-muted-foreground" />
									)}
								</div>
								<p className="text-xs text-muted-foreground">{subtitle}</p>
							</div>
						</div>

						<div className="flex items-center gap-2">
							<Button
								variant="ghost"
								size="sm"
								onClick={() => void handleRefresh()}
								disabled={isRefreshing}
								className="gap-1.5 text-muted-foreground"
							>
								<RefreshCcw className="size-3.5" />
								{t("refresh", "Refresh")}
							</Button>

							{unreadCount > 0 && (
								<Button
									variant="outline"
									size="sm"
									onClick={() => void handleMarkAllAsRead()}
									className="gap-1.5"
								>
									<CheckCheck className="size-3.5" />
									{t("markAllRead", "Mark all read")}
								</Button>
							)}
						</div>
					</div>

					<div className="relative mt-3 grid gap-2 sm:grid-cols-3">
						<SummaryTile
							label={t("notificationsSummaryUnread", "Unread")}
							value={unreadCount}
							icon={BellRing}
							loading={isSummaryLoading}
							iconClassName="text-primary"
						/>
						<SummaryTile
							label={t("notificationsSummaryInvitations", "Invitations")}
							value={invitationCount}
							icon={UserPlus}
							loading={isSummaryLoading}
							iconClassName="text-warning"
						/>
						<SummaryTile
							label={t("notificationsSummaryWorkflows", "Workflows")}
							value={notifications.length}
							icon={Workflow}
							loading={isSummaryLoading}
							iconClassName="text-info"
						/>
					</div>
				</motion.section>

				<Tabs
					value={activeTab}
					onValueChange={(value) => setActiveTab(value as NotificationsTab)}
					className="flex min-h-0 flex-1 flex-col"
				>
					<div className="flex flex-col gap-3 md:flex-row md:items-center md:justify-between">
						<TabsList className="h-auto w-full flex-wrap justify-start gap-2 rounded-2xl bg-muted/60 p-1 md:w-fit">
							<TabsTrigger value="all" className="gap-2 rounded-xl px-4 py-2">
								<Bell className="size-4" />
								{t("allActivity", "All Activity")}
								{totalCount > 0 && (
									<Badge variant="secondary">{totalCount}</Badge>
								)}
							</TabsTrigger>
							<TabsTrigger
								value="invitations"
								className="gap-2 rounded-xl px-4 py-2"
							>
								<UserPlus className="size-4" />
								{t("invitations", "Invitations")}
								{invitationCount > 0 && (
									<Badge variant="secondary">{invitationCount}</Badge>
								)}
							</TabsTrigger>
							<TabsTrigger
								value="notifications"
								className="gap-2 rounded-xl px-4 py-2"
							>
								<Workflow className="size-4" />
								{t("workflows", "Workflows")}
								{notifications.length > 0 && (
									<Badge variant="secondary">{notifications.length}</Badge>
								)}
							</TabsTrigger>
						</TabsList>

						<div className="flex min-h-9 items-center gap-2 text-sm text-muted-foreground">
							{isFetchingMore && (
								<Badge
									variant="outline"
									className="gap-1.5 border-border/60 bg-background/80"
								>
									<LoaderCircle className="size-3.5 animate-spin" />
									{t("loadingMore", "Loading more")}
								</Badge>
							)}
							<span className="hidden md:inline">
								{activeTab === "all"
									? t("everythingInOneStream", "Everything in one stream")
									: activeTab === "invitations"
										? t(
												"teamAndPackageInvitations",
												"Team and package invitations",
											)
										: t(
												"workflowAndSystemUpdates",
												"Workflow and system updates",
											)}
							</span>
						</div>
					</div>

					<TabsContent
						value="all"
						className="mt-3 min-h-0 flex-1 overflow-auto pr-1"
					>
						<NotificationsPanel>
							<AnimatePresence mode="popLayout">
								{showAllSkeleton ? (
									<NotificationsListSkeleton variant="all" />
								) : totalCount === 0 && hasLoadError ? (
									<NotificationsErrorState
										onRetry={() => void handleRefresh()}
										retrying={isRefreshing}
									/>
								) : totalCount === 0 ? (
									<NotificationsEmptyState
										title={t("noActivityJustYet", "No activity just yet")}
										description={t(
											"whenTeammatesInviteYouOrWorkflowsFinishFailOrNeedInputTheyWillAppearHere",
											"When teammates invite you or workflows finish, fail, or need input, they will appear here.",
										)}
										icon={MailOpen}
									/>
								) : (
									<>
										{invitations.map((invite, index) => (
											<InvitationCard
												key={`app-${invite.id}`}
												invite={invite}
												index={index}
												onAction={handleInviteAction}
											/>
										))}
										{packageInvitations.map((invite, index) => (
											<InvitationCard
												key={`package-${invite.id}`}
												invite={invite}
												index={invitations.length + index}
												onAction={handlePackageInviteAction}
											/>
										))}
										{notifications.map((notification, index) => (
											<NotificationCard
												key={notification.id}
												notification={notification}
												index={invitationCount + index}
												onMarkRead={handleMarkAsRead}
												onDelete={handleDeleteNotification}
											/>
										))}
										{hasLoadError && (
											<NotificationsErrorState
												onRetry={() => void handleRefresh()}
												retrying={isRefreshing}
											/>
										)}
										{(invitationsQuery.hasNextPage ||
											notificationsQuery.hasNextPage) && (
											<LoadMoreButton
												onClick={() => {
													if (invitationsQuery.hasNextPage) {
														void invitationsQuery.fetchNextPage();
													}
													if (notificationsQuery.hasNextPage) {
														void notificationsQuery.fetchNextPage();
													}
												}}
												loading={isFetchingMore}
											/>
										)}
									</>
								)}
							</AnimatePresence>
						</NotificationsPanel>
					</TabsContent>

					<TabsContent
						value="invitations"
						className="mt-3 min-h-0 flex-1 overflow-auto pr-1"
					>
						<NotificationsPanel>
							<AnimatePresence mode="popLayout">
								{showInvitationsSkeleton ? (
									<NotificationsListSkeleton variant="invitations" />
								) : invitationCount === 0 && hasInvitationLoadError ? (
									<NotificationsErrorState
										onRetry={() => void handleRefresh()}
										retrying={isRefreshing}
									/>
								) : invitationCount === 0 ? (
									<NotificationsEmptyState
										title={t("noPendingInvitations", "No pending invitations")}
										description={t(
											"workspaceProjectAndPackageInvitationsAppearHere",
											"Invitations to workspaces, projects, and packages appear here.",
										)}
										icon={UserPlus}
									/>
								) : (
									<>
										{invitations.map((invite, index) => (
											<InvitationCard
												key={`app-${invite.id}`}
												invite={invite}
												index={index}
												onAction={handleInviteAction}
											/>
										))}
										{packageInvitations.map((invite, index) => (
											<InvitationCard
												key={`package-${invite.id}`}
												invite={invite}
												index={invitations.length + index}
												onAction={handlePackageInviteAction}
											/>
										))}
										{hasInvitationLoadError && (
											<NotificationsErrorState
												onRetry={() => void handleRefresh()}
												retrying={isRefreshing}
											/>
										)}
										{invitationsQuery.hasNextPage && (
											<LoadMoreButton
												onClick={() => void invitationsQuery.fetchNextPage()}
												loading={invitationsQuery.isFetchingNextPage}
											/>
										)}
									</>
								)}
							</AnimatePresence>
						</NotificationsPanel>
					</TabsContent>

					<TabsContent
						value="notifications"
						className="mt-3 min-h-0 flex-1 overflow-auto pr-1"
					>
						<NotificationsPanel>
							<AnimatePresence mode="popLayout">
								{showNotificationsSkeleton ? (
									<NotificationsListSkeleton variant="notifications" />
								) : notifications.length === 0 && notificationsQuery.isError ? (
									<NotificationsErrorState
										onRetry={() => void handleRefresh()}
										retrying={isRefreshing}
									/>
								) : notifications.length === 0 ? (
									<NotificationsEmptyState
										title={t("noWorkflowUpdates", "No workflow updates")}
										description={t(
											"workflowRunsSystemNoticesAndOtherRuntimeUpdatesWillAppearHereAsTheyHappen",
											"Workflow runs, system notices, and other runtime updates will appear here as they happen.",
										)}
										icon={Workflow}
									/>
								) : (
									<>
										{notifications.map((notification, index) => (
											<NotificationCard
												key={notification.id}
												notification={notification}
												index={index}
												onMarkRead={handleMarkAsRead}
												onDelete={handleDeleteNotification}
											/>
										))}
										{notificationsQuery.hasNextPage && (
											<LoadMoreButton
												onClick={() => void notificationsQuery.fetchNextPage()}
												loading={notificationsQuery.isFetchingNextPage}
											/>
										)}
									</>
								)}
							</AnimatePresence>
						</NotificationsPanel>
					</TabsContent>
				</Tabs>
			</div>
		</main>
	);
}

function SummaryTile({
	label,
	value,
	icon: Icon,
	loading,
	iconClassName,
}: {
	label: string;
	value: number;
	icon: LucideIcon;
	loading: boolean;
	iconClassName: string;
}) {
	return (
		<div className="flex items-center gap-3 rounded-xl border border-border/50 bg-background/70 px-3.5 py-2.5">
			<div className="rounded-lg border border-border/50 bg-background/80 p-1.5">
				<Icon className={cn("size-3.5", iconClassName)} />
			</div>
			{loading ? (
				<Skeleton className="h-4 w-16" />
			) : (
				<div className="flex items-baseline gap-1.5">
					<span className="text-lg font-semibold tabular-nums text-foreground">
						{value}
					</span>
					<span className="text-xs text-muted-foreground">{label}</span>
				</div>
			)}
		</div>
	);
}

function NotificationsPanel({ children }: { children: ReactNode }) {
	return <div className="flex flex-col gap-2 py-1">{children}</div>;
}

function NotificationsEmptyState({
	title,
	description,
	icon: Icon,
}: {
	title: string;
	description: string;
	icon: LucideIcon;
}) {
	return (
		<motion.div
			initial={{ opacity: 0, scale: 0.98 }}
			animate={{ opacity: 1, scale: 1 }}
			exit={{ opacity: 0, scale: 0.98 }}
			transition={{ duration: 0.2 }}
			className="flex min-h-48 items-center justify-center"
		>
			<div className="flex flex-col items-center gap-3 text-center">
				<div className="rounded-xl border border-border/60 bg-muted/40 p-3">
					<Icon className="size-6 text-muted-foreground" />
				</div>
				<div className="space-y-1">
					<h3 className="text-sm font-medium text-foreground">{title}</h3>
					<p className="text-xs text-muted-foreground">{description}</p>
				</div>
			</div>
		</motion.div>
	);
}

function NotificationsErrorState({
	onRetry,
	retrying,
}: {
	onRetry: () => void;
	retrying: boolean;
}) {
	const { t } = useTranslation("common");
	return (
		<motion.div
			initial={{ opacity: 0, scale: 0.98 }}
			animate={{ opacity: 1, scale: 1 }}
			exit={{ opacity: 0, scale: 0.98 }}
			transition={{ duration: 0.2 }}
			className="flex min-h-48 items-center justify-center"
		>
			<div className="flex flex-col items-center gap-3 text-center">
				<div className="rounded-xl border border-destructive/30 bg-destructive/5 p-3">
					<TriangleAlert className="size-6 text-destructive" />
				</div>
				<div className="space-y-1">
					<h3 className="text-sm font-medium text-foreground">
						{t(
							"couldntLoadYourNotifications",
							"Couldn't load your notifications",
						)}
					</h3>
					<p className="text-xs text-muted-foreground">
						{t(
							"somethingWentWrongReachingTheServerCheckYourConnectionAndTryAgain",
							"Something went wrong reaching the server. Check your connection and try again.",
						)}
					</p>
				</div>
				<Button
					variant="outline"
					size="sm"
					onClick={onRetry}
					disabled={retrying}
					className="gap-1.5"
				>
					<RefreshCcw className={cn("size-3.5", retrying && "animate-spin")} />
					{t("retry", "Retry")}
				</Button>
			</div>
		</motion.div>
	);
}

function NotificationsListSkeleton({
	variant,
}: {
	variant: NotificationsTab;
}) {
	const rows = variant === "all" ? 4 : 3;

	return (
		<div className="flex flex-col gap-2">
			{Array.from({ length: rows }).map((_, index) => (
				<div
					key={`${variant}-skeleton-${index.toString()}`}
					className="flex items-start gap-3 rounded-xl border border-border/50 bg-background/85 px-4 py-3"
				>
					<Skeleton className="size-8 shrink-0 rounded-lg" />
					<div className="flex-1 space-y-2">
						<Skeleton className="h-4 w-48" />
						<Skeleton className="h-3 w-24" />
						<Skeleton className="h-3 w-64" />
					</div>
				</div>
			))}
		</div>
	);
}

function LoadMoreButton({
	onClick,
	loading,
}: {
	onClick: () => void;
	loading: boolean;
}) {
	return (
		<motion.div
			initial={{ opacity: 0, y: 12 }}
			animate={{ opacity: 1, y: 0 }}
			exit={{ opacity: 0, y: 12 }}
			transition={{ duration: 0.2 }}
			className="flex justify-center pt-2"
		>
			<Button
				variant="outline"
				onClick={onClick}
				disabled={loading}
				className="w-full max-w-md gap-2 bg-background/85"
			>
				{loading && <LoaderCircle className="size-4 animate-spin" />}
				{loading ? "Loading..." : "Load more"}
			</Button>
		</motion.div>
	);
}

type InvitationCardProps = {
	invite: IInvite | PackageInvitation;
	index: number;
	onAction: (id: string, action: "accept" | "decline") => Promise<void>;
};

function InvitationCard({
	invite,
	index,
	onAction,
}: Readonly<InvitationCardProps>) {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const [pendingAction, setPendingAction] = useState<
		"accept" | "decline" | null
	>(null);
	const packageInvite = "packageId" in invite ? invite : undefined;
	const appInvite = "app_id" in invite ? invite : undefined;
	const inviterId =
		"packageId" in invite ? invite.invitedById : invite.by_member_id;
	const createdAt =
		"packageId" in invite ? invite.createdAt : invite.created_at;
	const userLookup = useInvoke(
		backend.userState.lookupUser,
		backend.userState,
		[inviterId],
	);
	const handleAction = async (action: "accept" | "decline") => {
		if (pendingAction) return;
		setPendingAction(action);
		try {
			await onAction(invite.id, action);
		} finally {
			setPendingAction(null);
		}
	};

	const inviterLabel = userLookup.data
		? userDisplayName(userLookup.data)
		: null;

	return (
		<motion.div
			layout
			initial={{ opacity: 0, y: 16, scale: 0.98 }}
			animate={{ opacity: 1, y: 0, scale: 1 }}
			exit={{ opacity: 0, y: -10, scale: 0.98 }}
			transition={{ duration: 0.22, delay: index * 0.04 }}
		>
			<div className="rounded-xl border border-border/50 bg-background/85 px-4 py-3 transition-colors hover:border-primary/20 hover:bg-background/95">
				<div className="flex items-start gap-3">
					<div className="mt-0.5 rounded-lg border border-warning-line bg-warning-bg p-2">
						{packageInvite ? (
							<Package className="size-4 text-warning" />
						) : (
							<UserPlus className="size-4 text-warning" />
						)}
					</div>

					<div className="min-w-0 flex-1">
						<div className="flex items-center justify-between gap-2">
							<p className="truncate text-sm font-medium text-foreground">
								{(packageInvite
									? packageInvite.packageName || packageInvite.packageId
									: appInvite?.name) ?? t("newInvitation", "New invitation")}
							</p>
							<span className="shrink-0 text-xs text-muted-foreground">
								{formatRelativeTime(createdAt)}
							</span>
						</div>

						<div className="mt-0.5 flex items-center gap-1.5 text-xs text-muted-foreground">
							<Badge
								variant="outline"
								className="border-warning-line bg-warning-bg px-1.5 py-0 text-[10px] text-warning"
							>
								{packageInvite
									? t("packageInvitation", "Package invitation")
									: t("invitation", "Invitation")}
							</Badge>
							<span>{t("invitationFrom", "from")}</span>
							{inviterLabel ? (
								<span className="font-medium text-foreground/80">
									{inviterLabel}
								</span>
							) : userLookup.isLoading ? (
								<Skeleton className="h-3 w-16" />
							) : (
								<span className="font-medium text-foreground/80">
									{t("aTeammate", "a teammate")}
								</span>
							)}
						</div>

						{packageInvite && (
							<p className="mt-1 text-xs text-muted-foreground">
								{isMaintainer(packageInvite.permission)
									? t("packageMaintainerAccess", "Maintainer access")
									: t("packageUserAccess", "User access")}
							</p>
						)}
						{appInvite?.message && (
							<p className="mt-1 line-clamp-1 text-xs text-muted-foreground">
								{appInvite.message}
							</p>
						)}

						<div className="mt-2 flex flex-wrap gap-2">
							<Button
								onClick={() => void handleAction("accept")}
								disabled={pendingAction !== null}
								size="sm"
								className="h-9 gap-1.5 px-3 text-xs md:h-7"
							>
								<Check className="size-3" />
								{t("accept", "Accept")}
							</Button>
							<Button
								onClick={() => void handleAction("decline")}
								disabled={pendingAction !== null}
								variant="ghost"
								size="sm"
								className="h-9 gap-1.5 px-3 text-xs md:h-7"
							>
								<X className="size-3" />
								{t("decline", "Decline")}
							</Button>
						</div>
					</div>
				</div>
			</div>
		</motion.div>
	);
}

type NotificationCardProps = {
	notification: INotification;
	index: number;
	onMarkRead: (id: string, refresh?: boolean) => void;
	onDelete: (id: string) => void;
};

function NotificationCard({
	notification,
	index,
	onMarkRead,
	onDelete,
}: Readonly<NotificationCardProps>) {
	const { t } = useTranslation("common");
	const router = useRouter();

	const handleLinkClick = useCallback(() => {
		const link = notification.link;
		if (!link) {
			return;
		}

		if (!notification.read) {
			void onMarkRead(notification.id, false);
		}

		if (link.startsWith("http")) {
			window.open(link, "_blank", "noopener,noreferrer");
		} else {
			router.push(link);
		}
	}, [notification, onMarkRead, router]);

	const hasLink = Boolean(notification.link);
	const botId = notificationBotId(notification.link);

	const handleCardKeyDown = useCallback(
		(event: React.KeyboardEvent<HTMLDivElement>) => {
			if (!hasLink) return;
			if (event.key === "Enter" || event.key === " ") {
				event.preventDefault();
				handleLinkClick();
			}
		},
		[handleLinkClick, hasLink],
	);

	return (
		<motion.div
			layout
			initial={{ opacity: 0, y: 16, scale: 0.98 }}
			animate={{ opacity: 1, y: 0, scale: 1 }}
			exit={{ opacity: 0, y: -10, scale: 0.98 }}
			transition={{ duration: 0.22, delay: index * 0.035 }}
		>
			<div
				role={hasLink ? "button" : undefined}
				tabIndex={hasLink ? 0 : undefined}
				onClick={hasLink ? handleLinkClick : undefined}
				onKeyDown={hasLink ? handleCardKeyDown : undefined}
				className={cn(
					"group rounded-xl border px-4 py-3 transition-colors",
					hasLink &&
						"cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40",
					notification.read
						? "border-border/50 bg-background/85 hover:border-border/70 hover:bg-background/95"
						: "border-primary/20 bg-primary/3 hover:border-primary/30 hover:bg-primary/5",
				)}
			>
				<div className="flex items-start gap-3">
					<div
						className={cn(
							"mt-0.5 rounded-lg border p-2",
							notification.read
								? "border-border/50 bg-muted/50"
								: "border-primary/20 bg-primary/8",
						)}
					>
						{botId ? (
							<BotNotificationAvatar botId={botId} className="size-6" />
						) : (
							<NotificationIcon
								icon={notification.icon}
								appId={notification.app_id}
								read={notification.read}
							/>
						)}
					</div>

					<div className="min-w-0 flex-1">
						<div className="flex items-center justify-between gap-2">
							<p
								className={cn(
									"truncate text-sm font-medium",
									notification.read ? "text-foreground/80" : "text-foreground",
								)}
							>
								{notification.title}
							</p>
							<span className="shrink-0 text-xs text-muted-foreground">
								{formatRelativeTime(notification.created_at)}
							</span>
						</div>

						<div className="mt-0.5 flex items-center gap-1.5">
							<Badge
								variant={
									notification.notification_type === "WORKFLOW"
										? "default"
										: "secondary"
								}
								className="px-1.5 py-0 text-[10px]"
							>
								{notification.notification_type === "WORKFLOW"
									? "Workflow"
									: "System"}
							</Badge>
							{!notification.read && (
								<span className="size-1.5 rounded-full bg-primary" />
							)}
						</div>

						{notification.description && (
							<p className="mt-1 line-clamp-1 text-xs text-muted-foreground">
								{notification.description}
							</p>
						)}

						<div className="mt-2 flex flex-wrap gap-2">
							{notification.link && (
								<Button
									onClick={(event) => {
										event.stopPropagation();
										handleLinkClick();
									}}
									variant="outline"
									size="sm"
									className="h-9 gap-1.5 px-3 text-xs md:h-7"
								>
									<ExternalLink className="size-3" />
									{t("view", "View")}
								</Button>
							)}

							{!notification.read && (
								<Button
									onClick={(event) => {
										event.stopPropagation();
										onMarkRead(notification.id);
									}}
									variant="ghost"
									size="sm"
									className="h-9 gap-1.5 px-3 text-xs md:h-7"
								>
									<Check className="size-3" />
									{t("read", "Read")}
								</Button>
							)}

							<Button
								onClick={(event) => {
									event.stopPropagation();
									onDelete(notification.id);
								}}
								variant="ghost"
								size="sm"
								className="ml-auto h-9 gap-1.5 px-3 text-xs text-destructive hover:text-destructive md:h-7"
							>
								<Trash2 className="size-3" />
								{t("delete", "Delete")}
							</Button>
						</div>
					</div>
				</div>
			</div>
		</motion.div>
	);
}
