"use client";

import { useTranslation } from "@flow-like/locales";
import {
	AlertTriangleIcon,
	ArrowRightIcon,
	ExternalLinkIcon,
	InfoIcon,
	ShieldIcon,
	UsersIcon,
} from "lucide-react";
import type { ReactNode } from "react";
import { useCallback } from "react";
import { toast } from "sonner";
import { useAppPermissions } from "../../../hooks/use-app-permissions";
import { RolePermissions } from "../../../lib/permission/role-permission";
import { cn } from "../../../lib/utils";
import type { IApp } from "../../../types";
import { IAppVisibility } from "../../../types";
import {
	AlertDialog,
	AlertDialogAction,
	AlertDialogCancel,
	AlertDialogContent,
	AlertDialogDescription,
	AlertDialogFooter,
	AlertDialogHeader,
	AlertDialogTitle,
	AlertDialogTrigger,
} from "../../ui/alert-dialog";
import { Badge } from "../../ui/badge";
import { Button } from "../../ui/button";
import { Card } from "../../ui/card";
import { Skeleton } from "../../ui/skeleton";
import { PermissionNotice } from "../permission/permission-notice";
import {
	type IVisibilityEntityNoun,
	VISIBILITY_META,
	getVisibilityTransitionWarning,
	getVisibilityTransitions,
} from "./visibility-meta";

/** Result shape of a reviewed change; anything falsy means "applied now". */
export interface VisibilityChangeOutcome {
	reviewRequested?: boolean;
}

export interface EntityVisibilitySwitcherProps {
	entityId: string;
	visibility: IAppVisibility;
	canEdit: boolean;
	entityNoun: IVisibilityEntityNoun;
	onVisibilityChange: (
		entityId: string,
		newVisibility: IAppVisibility,
	) => Promise<VisibilityChangeOutcome> | Promise<void>;
	availableTransitions?: IAppVisibility[];
	docsUrl?: string;
}

const VISIBILITY_LEVELS: IAppVisibility[] = [
	IAppVisibility.Offline,
	IAppVisibility.Private,
	IAppVisibility.Prototype,
	IAppVisibility.PublicRequestAccess,
	IAppVisibility.Public,
];

function isPublicLevel(visibility: IAppVisibility): boolean {
	return (
		visibility === IAppVisibility.Public ||
		visibility === IAppVisibility.PublicRequestAccess
	);
}

export function EntityVisibilitySwitcher({
	entityId,
	visibility,
	canEdit,
	entityNoun,
	onVisibilityChange,
	availableTransitions,
	docsUrl = "https://docs.flow-like.com/guides/Apps/visibility/",
}: Readonly<EntityVisibilitySwitcherProps>) {
	const { t } = useTranslation("settings");
	const currentConfig = VISIBILITY_META[visibility];
	const transitions =
		availableTransitions ?? getVisibilityTransitions(visibility);

	const confirmVisibilityChange = useCallback(
		async (newVisibility: IAppVisibility) => {
			if (visibility === newVisibility) return;
			const config = VISIBILITY_META[newVisibility];
			try {
				const outcome = await onVisibilityChange(entityId, newVisibility);
				if (outcome?.reviewRequested) {
					toast.success(t("submittedForReview", "Submitted for review"), {
						description: t(
							"yourEntitynounStaysTitleUntilTheReviewIsComplete",
							"Your {{entityNoun}} stays {{title}} until the review is complete.",
							{ entityNoun, title: VISIBILITY_META[visibility].title },
						),
					});
					return;
				}
				toast.success(
					t("visibilityChangedToTitle", "Visibility changed to {{title}}", {
						title: config.title,
					}),
					{
						icon: <config.Icon className="w-4 h-4" />,
					},
				);
			} catch (error) {
				toast.error(
					error instanceof Error
						? error.message
						: t(
								"couldNotChangeTheVisibility",
								"Could not change the visibility",
							),
				);
			}
		},
		[entityId, entityNoun, onVisibilityChange, visibility, t],
	);

	if (!canEdit) {
		return null;
	}

	const levels = VISIBILITY_LEVELS.filter(
		(level) => entityNoun === "app" || level !== IAppVisibility.Offline,
	);

	return (
		<Card className="gap-4 px-5 py-5">
			<div className="flex flex-wrap items-start justify-between gap-2">
				<div className="space-y-0.5">
					<div className="text-sm font-semibold">
						{t("visibilityStatus", "Visibility Status")}
					</div>
					<p className="text-xs text-muted-foreground">
						{t(
							"controlWhoCanAccessYourEntitynounAndHowItapossShared",
							"Control who can access your {{entityNoun}} and how it's shared.",
							{ entityNoun },
						)}
					</p>
				</div>
				<a
					href={docsUrl}
					target="_blank"
					rel="noreferrer"
					className="flex items-center gap-1 text-xs text-muted-foreground hover:text-foreground"
				>
					{t(
						"learnMoreAboutVisibilityStatuses",
						"Learn more about visibility statuses",
					)}
					<ExternalLinkIcon className="size-3" />
				</a>
			</div>

			<div className="grid gap-2">
				{levels.map((level) => {
					const config = VISIBILITY_META[level];
					const current = level === visibility;
					const reachable = !current && transitions.includes(level);
					const needsReview =
						isPublicLevel(level) && !isPublicLevel(visibility);
					const row = (
						<button
							type="button"
							aria-current={current ? "true" : undefined}
							disabled={!current && !reachable}
							className={cn(
								"flex w-full items-center gap-3 rounded-lg border px-3.5 py-3 text-left transition-colors",
								current && "cursor-default border-primary bg-primary/5",
								reachable && "hover:border-primary/40 hover:bg-muted/50",
								!current && !reachable && "opacity-50",
							)}
						>
							<span
								className={cn(
									"grid size-4 shrink-0 place-items-center rounded-full border-2",
									current ? "border-primary" : "border-muted-foreground/40",
								)}
							>
								{current && <span className="size-2 rounded-full bg-primary" />}
							</span>
							<span
								className={cn("size-2.5 shrink-0 rounded-full", config.color)}
							/>
							<span className="min-w-0 flex-1">
								<span className="block text-sm font-medium">
									{config.title}
								</span>
								<span className="block text-xs text-muted-foreground">
									{config.description}
								</span>
							</span>
							{current ? (
								<Badge className="shrink-0 text-[10px]">
									{t("currentVisibility", "Current")}
								</Badge>
							) : reachable && needsReview ? (
								<Badge variant="outline" className="shrink-0 text-[10px]">
									{t("needsReview", "Needs review")}
								</Badge>
							) : null}
						</button>
					);
					if (!reachable) return <div key={level}>{row}</div>;
					const warning = getVisibilityTransitionWarning(
						visibility,
						level,
						entityNoun,
					);
					return (
						<CustomVerificationDialog
							key={level}
							title={warning.title}
							description={warning.message}
							severity={warning.severity}
							confirmText="Change Visibility"
							onConfirm={() => confirmVisibilityChange(level)}
							content={
								<div className="flex items-center justify-center gap-2 rounded-lg bg-muted p-3">
									<div
										className={`h-2 w-2 rounded-full ${currentConfig.color}`}
									/>
									<span className="text-sm font-medium">
										{currentConfig.title}
									</span>
									<ArrowRightIcon className="h-4 w-4 text-muted-foreground" />
									<div className={`h-2 w-2 rounded-full ${config.color}`} />
									<span className="text-sm font-medium">{config.title}</span>
								</div>
							}
						>
							{row}
						</CustomVerificationDialog>
					);
				})}
			</div>

			<div className="space-y-1 border-t pt-3 text-xs text-muted-foreground">
				{entityNoun === "app" && visibility === IAppVisibility.Offline && (
					<div className="flex items-center gap-1.5">
						<ShieldIcon className="size-3" />
						{t(
							"offlineAppsCannotChangeVisibilityStatus",
							"Offline apps cannot change visibility status",
						)}
					</div>
				)}
				<div className="flex items-center gap-1.5">
					<UsersIcon className="size-3" />
					{t(
						"publicTransitionsRequireCentralReview13Days",
						"Public transitions require central review (1-3 days)",
					)}
				</div>
			</div>
		</Card>
	);
}

export interface VisibilityStatusSwitcherProps {
	localApp: IApp;
	canEdit: boolean;
	onVisibilityChange: (
		appId: string,
		newVisibility: IAppVisibility,
	) => Promise<void>;
	docsUrl?: string;
}

/**
 * App-scoped wrapper. `PATCH /apps/{id}/visibility` is
 * `ensure_permission!(.., Owner)`, so the caller's own role decides here
 * rather than at the mount site — every config surface embedding this would
 * otherwise have to repeat the check, and today none of them do.
 */
export function VisibilityStatusSwitcher({
	localApp,
	canEdit,
	onVisibilityChange,
	docsUrl,
}: Readonly<VisibilityStatusSwitcherProps>) {
	const { t } = useTranslation("settings");
	const permissions = useAppPermissions(localApp.id);
	const visibility = localApp.visibility ?? IAppVisibility.Offline;
	const mayChange = canEdit && permissions.can(RolePermissions.Owner);

	if (permissions.isLoading) {
		return <Skeleton className="h-64 w-full" />;
	}

	// `EntityVisibilitySwitcher` renders nothing at all without `canEdit`, and
	// this card is the only place the app's current visibility is stated — so a
	// member who cannot change it must still be told what it is, and why.
	if (!mayChange) {
		return (
			<PermissionNotice
				tone="readOnly"
				title={t(
					"onlyAnOwnerCanChangeVisibility",
					"Only an owner can change visibility",
				)}
				description={t(
					"thisProjectIsCurrentlyTitleYourRoleCanSeeThatButNotChangeWhoMayReachIt",
					"This project is currently {{title}}. Your role can see that, but not change who may reach it.",
					{ title: VISIBILITY_META[visibility].title },
				)}
				missing={[RolePermissions.Owner]}
			/>
		);
	}

	return (
		<EntityVisibilitySwitcher
			entityId={localApp.id}
			visibility={visibility}
			canEdit
			entityNoun="app"
			onVisibilityChange={onVisibilityChange}
			docsUrl={docsUrl}
		/>
	);
}

interface CustomVerificationDialogProps {
	children: ReactNode;
	title: string;
	description: string;
	severity: "warning" | "danger" | "info";
	confirmText?: string;
	cancelText?: string;
	onConfirm: () => void | Promise<void>;
	content?: ReactNode;
}

function CustomVerificationDialog({
	children,
	title,
	description,
	severity,
	confirmText = "Confirm",
	cancelText = "Cancel",
	onConfirm,
	content,
}: Readonly<CustomVerificationDialogProps>) {
	const getSeverityConfig = () => {
		switch (severity) {
			case "danger":
				return {
					icon: <AlertTriangleIcon className="h-5 w-5 text-destructive" />,
					iconBg: "bg-destructive/10",
					buttonVariant: "destructive" as const,
				};
			case "warning":
				return {
					icon: <AlertTriangleIcon className="h-5 w-5 text-orange-500" />,
					iconBg: "bg-orange-50 dark:bg-orange-950",
					buttonVariant: "default" as const,
				};
			default:
				return {
					icon: <InfoIcon className="h-5 w-5 text-blue-500" />,
					iconBg: "bg-blue-50 dark:bg-blue-950",
					buttonVariant: "default" as const,
				};
		}
	};

	const config = getSeverityConfig();

	return (
		<AlertDialog>
			<AlertDialogTrigger asChild>{children}</AlertDialogTrigger>
			<AlertDialogContent className="sm:max-w-[425px]">
				<AlertDialogHeader>
					<div className="flex items-center gap-3">
						<div className={`p-2 rounded-full ${config.iconBg}`}>
							{config.icon}
						</div>
						<AlertDialogTitle className="text-left">{title}</AlertDialogTitle>
					</div>
					<AlertDialogDescription className="text-left text-muted-foreground">
						{description}
					</AlertDialogDescription>
				</AlertDialogHeader>
				{content && <div className="py-4">{content}</div>}
				<AlertDialogFooter className="flex-col sm:flex-row gap-2">
					<AlertDialogCancel asChild>
						<Button variant="outline" className="w-full sm:w-auto">
							{cancelText}
						</Button>
					</AlertDialogCancel>
					<AlertDialogAction asChild>
						<Button
							variant={config.buttonVariant}
							onClick={onConfirm}
							className="w-full sm:w-auto"
						>
							{confirmText}
						</Button>
					</AlertDialogAction>
				</AlertDialogFooter>
			</AlertDialogContent>
		</AlertDialog>
	);
}
