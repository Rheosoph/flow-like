"use client";

import { useTranslation } from "@flow-like/locales";
import { useQueryClient } from "@tanstack/react-query";
import { useSearchParams } from "next/navigation";
import type { ReactNode } from "react";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { useInvalidateInvoke, useInvoke } from "../../../hooks";
import { useApiAccountId } from "../../../hooks/use-api-account-id";
import type { IApp } from "../../../lib";
import { IAppStatus, IAppVisibility, RolePermissions } from "../../../lib";
import { removeAppFromProfile } from "../../../lib/add-app-to-profile";
import { getApiOrigin } from "../../../lib/api-url";
import { isRecord } from "../../../lib/response-shape";
import { cn } from "../../../lib/utils";
import { useBackend } from "../../../state/backend-state";
import { Card } from "../../ui/card";
import { Skeleton } from "../../ui/skeleton";
import { AppUsageBudget } from "../app-usage-budget";
import { BotAccessCard } from "../bot-access/bot-access-card";
import { AppDangerZone } from "../dashboard/app-danger-zone";
import { useDashboardPermissions } from "../dashboard/use-project-signals";
import { AllowForkingCard } from "../forking/allow-forking-card";
import { ForkLineageCard } from "../forking/fork-lineage-card";
import { PermissionNotice } from "../permission";
import { AppRealtimeSettings } from "../realtime/app-realtime-settings";
import { VisibilityStatusSwitcher } from "../visibility-status/visibility-status-switcher";

export interface ProjectSettingsPageProps {
	/** The host's way to copy the project — fork, duplicate or upload. */
	forkAction?: (app: IApp, appName: string) => ReactNode;
	/** The host's export entry, shown first in the danger zone. */
	exportAction?: (app: IApp) => ReactNode;
	/** Fired once the project has left the library, deleted or quit. */
	onDeleted: () => void | Promise<void>;
}

interface SectionSpec {
	id: string;
	label: string;
}

function SettingsSection({
	id,
	title,
	description,
	tone,
	children,
}: Readonly<{
	id: string;
	title: string;
	description?: string;
	tone?: "danger";
	children: ReactNode;
}>) {
	return (
		<section id={id} className="flex scroll-mt-4 flex-col gap-3">
			<div className="space-y-0.5">
				<h2
					className={cn(
						"text-base font-semibold",
						tone === "danger" && "text-destructive",
					)}
				>
					{title}
				</h2>
				{description && (
					<p className="text-sm text-muted-foreground">{description}</p>
				)}
			</div>
			{children}
		</section>
	);
}

function StatusControl({
	app,
	canEdit,
	onChanged,
}: Readonly<{
	app: IApp;
	canEdit: boolean;
	onChanged: () => Promise<void> | void;
}>) {
	const { t } = useTranslation("settings");
	const backend = useBackend();
	const [saving, setSaving] = useState(false);
	const current = app.status ?? IAppStatus.Active;
	const labels: Record<IAppStatus, string> = {
		[IAppStatus.Active]: t("active", "Active"),
		[IAppStatus.Inactive]: t("inactive", "Inactive"),
		[IAppStatus.Archived]: t("archived", "Archived"),
	};

	const select = useCallback(
		async (status: IAppStatus) => {
			if (!canEdit || saving || status === current) return;
			setSaving(true);
			try {
				await backend.appState.updateApp({ ...app, status });
				await onChanged();
			} catch (error) {
				toast.error(
					error instanceof Error
						? error.message
						: t("projectSettings.statusFailed", "Could not change the status"),
				);
			} finally {
				setSaving(false);
			}
		},
		[app, backend.appState, canEdit, current, onChanged, saving, t],
	);

	return (
		<Card className="flex-row flex-wrap items-center gap-4 px-5 py-4">
			<p className="min-w-0 flex-1 text-sm text-muted-foreground">
				{t(
					"projectSettings.statusDescription",
					"Shown on the store page and the dashboard. FlowPilot sets Inactive while it builds a new app.",
				)}
			</p>
			<fieldset
				aria-label={t("status", "Status")}
				className="flex gap-0.5 rounded-lg bg-muted p-0.5"
			>
				{Object.values(IAppStatus).map((status) => (
					<button
						key={status}
						type="button"
						aria-pressed={status === current}
						disabled={!canEdit || saving}
						onClick={() => void select(status)}
						className={cn(
							"rounded-md px-3 py-1.5 text-sm transition-colors disabled:cursor-not-allowed",
							status === current
								? "bg-background font-medium shadow-sm"
								: "text-muted-foreground hover:text-foreground",
						)}
					>
						{labels[status]}
					</button>
				))}
			</fieldset>
		</Card>
	);
}

function useHashScroll(ready: boolean) {
	useEffect(() => {
		if (!ready) return;
		const id = window.location.hash.slice(1);
		if (!id) return;
		const frame = requestAnimationFrame(() =>
			document.getElementById(id)?.scrollIntoView({ block: "start" }),
		);
		return () => cancelAnimationFrame(frame);
	}, [ready]);
}

function SectionIndex({ sections }: Readonly<{ sections: SectionSpec[] }>) {
	const { t } = useTranslation("settings");
	return (
		<nav
			aria-label={t("projectSettings.onThisPage", "On this page")}
			className="hidden flex-col gap-0.5 text-sm lg:sticky lg:top-0 lg:flex lg:self-start"
		>
			<span className="px-2.5 pb-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">
				{t("projectSettings.onThisPage", "On this page")}
			</span>
			{sections.map((section) => (
				<a
					key={section.id}
					href={`#${section.id}`}
					onClick={(event) => {
						event.preventDefault();
						document
							.getElementById(section.id)
							?.scrollIntoView({ behavior: "smooth", block: "start" });
						history.replaceState(null, "", `#${section.id}`);
					}}
					className={cn(
						"rounded-md px-2.5 py-1.5 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground",
						section.id === "danger" && "text-destructive",
					)}
				>
					{section.label}
				</a>
			))}
		</nav>
	);
}

/**
 * Settings: who can reach the project, how it may be copied, its status, what
 * it may spend, and how to give it up. Every control here applies at once.
 * Every member may open it — a member who cannot change anything still needs
 * to read the visibility and to quit the project.
 */
export function ProjectSettingsPage({
	forkAction,
	exportAction,
	onDeleted,
}: Readonly<ProjectSettingsPageProps>) {
	const { t } = useTranslation("settings");
	const searchParams = useSearchParams();
	const appId = searchParams.get("id") ?? "";
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	const queryClient = useQueryClient();
	const permissions = useDashboardPermissions(appId);
	const accountId = useApiAccountId();

	const app = useInvoke(
		backend.appState.getApp,
		backend.appState,
		[appId],
		appId.length > 0,
	);
	const metadata = useInvoke(
		backend.appState.getAppMeta,
		backend.appState,
		[appId],
		appId.length > 0,
	);

	const refreshApp = useCallback(async () => {
		await app.refetch();
		await invalidate(backend.appState.getApps, []);
	}, [app, invalidate, backend.appState]);

	const handleVisibilityChange = useCallback(
		async (id: string, next: IAppVisibility) => {
			await backend.appState.changeAppVisibility(id, next);
			await invalidate(backend.appState.getApp, [id]);
			await invalidate(backend.appState.getApps, []);
			await queryClient.invalidateQueries({
				queryKey: ["app-publication-requests", id],
			});
			await refreshApp();
		},
		[backend.appState, invalidate, queryClient, refreshApp],
	);

	const handleDelete = useCallback(async () => {
		await backend.appState.deleteApp(appId);
		await invalidate(backend.appState.getApps, []);
		await onDeleted();
	}, [appId, backend.appState, invalidate, onDeleted]);

	const handleLeave = useCallback(async () => {
		await backend.appState.leaveApp(appId);
		// The profile is what the library lists, and every per-app query now
		// answers 403 — clear both before the host navigates away.
		await removeAppFromProfile(backend, appId);
		await invalidate(backend.appState.getApps, []);
		await invalidate(backend.userState.getSettingsProfile, []);
		await invalidate(backend.appState.getApp, [appId]);
		await invalidate(backend.appState.getAppMeta, [appId]);
		await onDeleted();
	}, [appId, backend, invalidate, onDeleted]);

	const ready =
		appId.length > 0 && isRecord(app.data) && !permissions.isLoading;
	useHashScroll(ready);

	if (!ready || !app.data) {
		return (
			<div className="mx-auto w-full max-w-5xl space-y-4 px-1">
				<Skeleton className="h-10 w-40" />
				<Skeleton className="h-80 w-full rounded-xl" />
				<Skeleton className="h-48 w-full rounded-xl" />
			</div>
		);
	}

	const localApp = app.data;
	const appName = metadata.data?.name ?? appId;
	const offline = localApp.visibility === IAppVisibility.Offline;
	const showUsage =
		permissions.known && permissions.canReadCompliance && !offline;
	const showRealtime =
		!offline &&
		permissions.known &&
		permissions.canWriteApp &&
		accountId &&
		backend.registryState.getAppRealtimePolicy &&
		backend.registryState.putAppRealtimePolicy;

	const sections: SectionSpec[] = [
		{ id: "access", label: t("access", "Access") },
		{ id: "sharing", label: t("sharing", "Sharing") },
		{ id: "status", label: t("status", "Status") },
		...(showRealtime
			? [{ id: "realtime", label: t("realtime.title", "Realtime") }]
			: []),
		...(showUsage
			? [
					{
						id: "usage",
						label: t("projectSettings.usageLimit", "Usage limit"),
					},
				]
			: []),
		{ id: "danger", label: t("dangerZone", "Danger zone") },
	];

	return (
		<div className="mx-auto grid w-full max-w-5xl gap-8 px-1 pb-10 lg:grid-cols-[minmax(0,1fr)_180px]">
			<div className="flex min-w-0 flex-col gap-8">
				<div className="space-y-1">
					<h1 className="text-2xl font-bold tracking-tight">
						{t("settings", "Settings")}
					</h1>
					<p className="text-sm text-muted-foreground">
						{t(
							"projectSettings.description",
							"Who can reach this project, what it may spend, and what happens to it. Changes apply as you make them.",
						)}
					</p>
				</div>

				<SettingsSection
					id="access"
					title={t("access", "Access")}
					description={t(
						"projectSettings.accessDescription",
						"Each step up unlocks more. Team and Roles need Prototype or above.",
					)}
				>
					<VisibilityStatusSwitcher
						localApp={localApp}
						canEdit={permissions.canWriteApp}
						onVisibilityChange={handleVisibilityChange}
					/>
				</SettingsSection>

				<SettingsSection
					id="sharing"
					title={t("sharing", "Sharing")}
					description={t(
						"projectSettings.sharingDescription",
						"Copies of this project, and bots acting for its members.",
					)}
				>
					<ForkLineageCard
						localApp={localApp}
						canEdit={offline || (permissions.known && permissions.canWriteApp)}
					/>
					{!offline && (
						<AllowForkingCard
							localApp={localApp}
							canEdit={permissions.canWriteApp}
							onChanged={refreshApp}
						/>
					)}
					<BotAccessCard
						localApp={localApp}
						canEdit={permissions.canWriteApp}
						onChanged={refreshApp}
					/>
					{forkAction?.(localApp, appName)}
				</SettingsSection>

				<SettingsSection id="status" title={t("status", "Status")}>
					{!permissions.canWriteApp && (
						<PermissionNotice
							tone="readOnly"
							title={t(
								"projectSettings.statusReadonly",
								"Only an owner can change the status",
							)}
							missing={[RolePermissions.Owner]}
						/>
					)}
					<StatusControl
						app={localApp}
						canEdit={permissions.canWriteApp}
						onChanged={refreshApp}
					/>
				</SettingsSection>

				{showRealtime && accountId && (
					<SettingsSection
						id="realtime"
						title={t("realtime.title", "Realtime")}
						description={t(
							"realtime.description",
							"Connect package widgets and workflows through message channels. Use WebRTC rooms for direct data exchange between members.",
						)}
					>
						<AppRealtimeSettings
							key={JSON.stringify([
								getApiOrigin(backend.profile),
								appId,
								accountId,
							])}
							appId={appId}
							accountId={accountId}
						/>
					</SettingsSection>
				)}

				{showUsage && (
					<SettingsSection
						id="usage"
						title={t("projectSettings.usageLimit", "Usage limit")}
					>
						<AppUsageBudget appId={appId} canEdit={permissions.canWriteApp} />
					</SettingsSection>
				)}

				<SettingsSection
					id="danger"
					title={t("dangerZone", "Danger zone")}
					tone="danger"
				>
					{exportAction?.(localApp)}
					<AppDangerZone
						appId={appId}
						canEdit={permissions.canWriteApp}
						onDeleted={handleDelete}
						onLeft={handleLeave}
					/>
				</SettingsSection>
			</div>
			<SectionIndex sections={sections} />
		</div>
	);
}
