"use client";

import { i18n as i18next, useTranslation } from "@flow-like/locales";
import {
	CheckCircle2,
	Clock3,
	ExternalLink,
	FileText,
	MessageSquare,
	PauseCircle,
	XCircle,
} from "lucide-react";
import Link from "next/link";
import type { ReactNode } from "react";
import { useAppPermissions } from "../../../hooks/use-app-permissions";
import { useFeatures } from "../../../hooks/use-features";
import { useInvoke } from "../../../hooks/use-invoke";
import { apiErrorMessage } from "../../../lib/api-error";
import { CONFIG_ROUTES, configHref } from "../../../lib/config-nav";
import { RolePermissions } from "../../../lib/permission/role-permission";
import { IAppVisibility } from "../../../lib/schema/app/app";
import {
	userAvatarUrl,
	userDisplayName,
	userInitials,
} from "../../../lib/user-display";
import { cn } from "../../../lib/utils";
import { useBackend } from "../../../state/backend-state";
import { AppReviewsSection } from "../../store/app-reviews-section";
import {
	Avatar,
	AvatarFallback,
	AvatarImage,
	Badge,
	Button,
	Card,
	CardContent,
	CardDescription,
	CardHeader,
	CardTitle,
	RelativeTime,
	Separator,
	Skeleton,
} from "../../ui";
import { Meter } from "../dashboard/dashboard-primitives";
import {
	isOnlineVisibility,
	useAiActStatus,
	useListingChecklist,
} from "../dashboard/use-project-signals";
import { SectionLockedPanel } from "../permission/permission-gate";
import { AppAiActWizard } from "./app-ai-act-wizard";
import type {
	AppPublicationLogItem,
	AppPublicationRequestItem,
} from "./app-publication-review-card";
import { VISIBILITY_META } from "./visibility-meta";

function formatLabel(value: string) {
	return value.replaceAll("_", " ");
}

function statusConfig(status: string): {
	variant: "default" | "secondary" | "destructive";
	icon: ReactNode;
	color: string;
	label: string;
	description: string;
} {
	switch (status) {
		case "accepted":
			return {
				variant: "default",
				icon: <CheckCircle2 className="h-5 w-5 text-green-600" />,
				color: "border-green-500/30 bg-green-500/5",
				label: i18next.t("accepted", "Accepted"),
				description: i18next.t(
					"yourAppHasBeenApprovedAndTheVisibilityChangeIsNowActive",
					"Your app has been approved and the visibility change is now active.",
				),
			};
		case "rejected":
			return {
				variant: "destructive",
				icon: <XCircle className="h-5 w-5 text-red-600" />,
				color: "border-red-500/30 bg-red-500/5",
				label: i18next.t("rejected", "Rejected"),
				description: i18next.t(
					"yourRequestWasNotApprovedReviewTheAuditorFeedbackBelowAndTryAgainAfterMakingTheSuggestedChanges",
					"Your request was not approved. Review the auditor feedback below and try again after making the suggested changes.",
				),
			};
		case "on_hold":
			return {
				variant: "secondary",
				icon: <PauseCircle className="h-5 w-5 text-orange-500" />,
				color: "border-orange-500/30 bg-orange-500/5",
				label: i18next.t("onHold", "On Hold"),
				description: i18next.t(
					"yourRequestIsOnHoldAnAuditorMayNeedMoreInformationOrTimeToReviewCheckBackSoon",
					"Your request is on hold. An auditor may need more information or time to review. Check back soon.",
				),
			};
		default:
			return {
				variant: "secondary",
				icon: <Clock3 className="h-5 w-5 text-blue-500" />,
				color: "border-blue-500/30 bg-blue-500/5",
				label: i18next.t("pendingReview", "Pending Review"),
				description: i18next.t(
					"yourRequestIsInTheReviewQueueThisTypicallyTakes13BusinessDays",
					"Your request is in the review queue. This typically takes 1–3 business days.",
				),
			};
	}
}

function actorLabel(log: AppPublicationLogItem) {
	return userDisplayName(log.author, "System");
}

function StepIndicator({
	step,
	currentStep,
}: { step: number; currentStep: number }) {
	const completed = step < currentStep;
	const active = step === currentStep;

	return (
		<div className="flex flex-col items-center">
			<div
				className={`w-8 h-8 rounded-full flex items-center justify-center text-sm font-medium transition-colors ${
					completed
						? "bg-primary text-primary-foreground"
						: active
							? "bg-primary/20 text-primary border-2 border-primary"
							: "bg-muted text-muted-foreground"
				}`}
			>
				{completed ? <CheckCircle2 className="h-4 w-4" /> : step}
			</div>
		</div>
	);
}

function getReviewStep(status: string): number {
	switch (status) {
		case "accepted":
			return 4;
		case "rejected":
			return 3;
		case "on_hold":
			return 2;
		default:
			return 2;
	}
}

/** The server answered "not yours to read" rather than failing. */
function isPermissionDenied(error: unknown): boolean {
	const status = (error as { status?: number } | null | undefined)?.status;
	return status === 401 || status === 403;
}

function ActiveRequest({
	request,
	docsUrl,
}: Readonly<{ request: AppPublicationRequestItem; docsUrl: string }>) {
	const { t } = useTranslation("settings");
	const config = statusConfig(request.status);
	const step = getReviewStep(request.status);

	return (
		<div className="space-y-4">
			{/* Status Card */}
			<Card className={config.color}>
				<CardHeader>
					<div className="flex items-start justify-between">
						<div className="flex items-center gap-3">
							{config.icon}
							<div>
								<CardTitle className="text-base">{config.label}</CardTitle>
								<CardDescription className="mt-1">
									{config.description}
								</CardDescription>
							</div>
						</div>
						<Badge variant="outline">
							{t("target", "Target:")} {formatLabel(request.targetVisibility)}
						</Badge>
					</div>
				</CardHeader>
				<CardContent>
					{/* Progress Stepper */}
					<div className="flex items-center gap-0 w-full">
						<StepIndicator step={1} currentStep={step} />
						<div
							className={`flex-1 h-0.5 ${step > 1 ? "bg-primary" : "bg-muted"}`}
						/>
						<StepIndicator step={2} currentStep={step} />
						<div
							className={`flex-1 h-0.5 ${step > 2 ? "bg-primary" : "bg-muted"}`}
						/>
						<StepIndicator step={3} currentStep={step} />
						<div
							className={`flex-1 h-0.5 ${step > 3 ? "bg-primary" : "bg-muted"}`}
						/>
						<StepIndicator step={4} currentStep={step} />
					</div>
					<div className="flex justify-between mt-2">
						<span className="text-xs text-muted-foreground">
							{t("submitted", "Submitted")}
						</span>
						<span className="text-xs text-muted-foreground">
							{t("inReview", "In Review")}
						</span>
						<span className="text-xs text-muted-foreground">
							{t("decision", "Decision")}
						</span>
						<span className="text-xs text-muted-foreground">
							{t("published", "Published")}
						</span>
					</div>

					<Separator className="my-4" />

					<div className="grid grid-cols-2 gap-4 text-sm">
						<div>
							<span className="text-muted-foreground">
								{t("submitted", "Submitted")}
							</span>
							<div className="font-medium">
								<RelativeTime
									value={request.createdAt}
									fallback={request.createdAt || "Unknown"}
								/>
							</div>
						</div>
						<div>
							<span className="text-muted-foreground">
								{t("lastUpdated", "Last Updated")}
							</span>
							<div className="font-medium">
								<RelativeTime
									value={request.updatedAt}
									fallback={request.updatedAt || "Unknown"}
								/>
							</div>
						</div>
					</div>
				</CardContent>
			</Card>

			{/* Review Timeline */}
			<Card>
				<CardHeader>
					<CardTitle className="text-base flex items-center gap-2">
						<MessageSquare className="h-4 w-4" />
						{t("reviewActivity", "Review Activity")}
					</CardTitle>
					<CardDescription>
						{t(
							"communicationAndStatusUpdatesFromAuditors",
							"Communication and status updates from auditors",
						)}
					</CardDescription>
				</CardHeader>
				<CardContent>
					{request.logs.length === 0 ? (
						<div className="text-center py-6">
							<Clock3 className="h-8 w-8 mx-auto text-muted-foreground/40 mb-2" />
							<p className="text-sm text-muted-foreground">
								{t(
									"noReviewActivityYetYourRequestIsInTheQueue",
									"No review activity yet. Your request is in the queue.",
								)}
							</p>
						</div>
					) : (
						<div className="relative">
							{/* Timeline line */}
							<div className="absolute left-4 top-0 bottom-0 w-px bg-border" />
							<div className="space-y-4">
								{request.logs.map((log) => {
									const label = actorLabel(log);

									return (
										<div
											key={log.id}
											className="relative flex items-start gap-4 pl-0"
										>
											<div className="relative z-10 bg-background">
												<Avatar className="h-8 w-8 border">
													<AvatarImage
														src={userAvatarUrl(log.author)}
														alt={label}
													/>
													<AvatarFallback className="text-xs">
														{userInitials(label)}
													</AvatarFallback>
												</Avatar>
											</div>
											<div className="min-w-0 flex-1 pb-4">
												<div className="flex flex-wrap items-center gap-2 text-sm">
													<span className="font-medium">{label}</span>
													<span className="text-muted-foreground">
														<RelativeTime
															value={log.createdAt}
															fallback={log.createdAt || "Unknown"}
														/>
													</span>
													{log.visibility && (
														<Badge variant="outline" className="text-xs">
															{formatLabel(log.visibility)}
														</Badge>
													)}
												</div>
												{log.message ? (
													<p className="mt-1 text-sm text-muted-foreground bg-muted/50 rounded-lg p-3">
														{log.message}
													</p>
												) : (
													<p className="mt-1 text-sm text-muted-foreground italic">
														{t("noCommentProvided", "No comment provided.")}
													</p>
												)}
											</div>
										</div>
									);
								})}
							</div>
						</div>
					)}
				</CardContent>
			</Card>

			{/* What to Expect */}
			<Card>
				<CardHeader>
					<CardTitle className="text-base flex items-center gap-2">
						<FileText className="h-4 w-4" />
						{t("whatToExpect", "What to Expect")}
					</CardTitle>
				</CardHeader>
				<CardContent>
					<ul className="space-y-2 text-sm text-muted-foreground">
						<li className="flex items-start gap-2">
							<CheckCircle2 className="h-4 w-4 mt-0.5 text-green-600 shrink-0" />
							{t(
								"reviewsTypicallyTake13BusinessDays",
								"Reviews typically take 1–3 business days.",
							)}
						</li>
						<li className="flex items-start gap-2">
							<CheckCircle2 className="h-4 w-4 mt-0.5 text-green-600 shrink-0" />
							{t(
								"anAuditorWillCheckYourAppMetadataDescriptionAndContent",
								"An auditor will check your app metadata, description, and content.",
							)}
						</li>
						<li className="flex items-start gap-2">
							<CheckCircle2 className="h-4 w-4 mt-0.5 text-green-600 shrink-0" />
							{t(
								"youaposllReceiveAnEmailNotificationWhenADecisionIsMade",
								"You'll receive an email notification when a decision is made.",
							)}
						</li>
						<li className="flex items-start gap-2">
							<CheckCircle2 className="h-4 w-4 mt-0.5 text-green-600 shrink-0" />
							{t(
								"ifRejectedYouCanAddressTheFeedbackAndResubmit",
								"If rejected, you can address the feedback and resubmit.",
							)}
						</li>
					</ul>
					<div className="mt-4">
						<a href={docsUrl} target="_blank" rel="noreferrer">
							<Button variant="outline" size="sm" className="gap-1">
								{t(
									"readThePublicationGuidelines",
									"Read the publication guidelines",
								)}
								<ExternalLink className="h-3 w-3" />
							</Button>
						</a>
					</div>
				</CardContent>
			</Card>
		</div>
	);
}

function PastRequests({
	requests,
}: Readonly<{ requests: AppPublicationRequestItem[] }>) {
	const { t } = useTranslation("settings");
	const pastRequests = requests;
	return (
		<Card>
			<CardHeader>
				<CardTitle className="text-base">
					{t("previousRequests", "Previous Requests")}
				</CardTitle>
				<CardDescription>
					{t(
						"historyOfPastPublicationReviewDecisions",
						"History of past publication review decisions",
					)}
				</CardDescription>
			</CardHeader>
			<CardContent className="space-y-3">
				{pastRequests.map((request) => {
					const config = statusConfig(request.status);

					return (
						<div
							key={request.id}
							className="rounded-lg border bg-background/80 p-4"
						>
							<div className="flex flex-wrap items-center gap-2">
								<Badge variant={config.variant}>
									<span className="flex items-center gap-1">
										{statusConfig(request.status).icon}
										{config.label}
									</span>
								</Badge>
								<Badge variant="outline">
									{t("target", "Target:")}{" "}
									{formatLabel(request.targetVisibility)}
								</Badge>
								<span className="text-xs text-muted-foreground">
									<RelativeTime
										value={request.updatedAt}
										fallback={request.updatedAt || "Unknown"}
									/>
								</span>
							</div>

							{request.logs.length > 0 && (
								<div className="mt-3 space-y-2">
									{request.logs.map((log) => {
										const label = actorLabel(log);

										return (
											<div key={log.id} className="flex items-start gap-3">
												<Avatar className="h-6 w-6">
													<AvatarImage
														src={userAvatarUrl(log.author)}
														alt={label}
													/>
													<AvatarFallback className="text-xs">
														{userInitials(label)}
													</AvatarFallback>
												</Avatar>
												<div className="min-w-0 flex-1">
													<div className="flex flex-wrap items-center gap-1 text-xs">
														<span className="font-medium">{label}</span>
														<span className="text-muted-foreground">
															<RelativeTime
																value={log.createdAt}
																fallback={log.createdAt || "Unknown"}
															/>
														</span>
													</div>
													{log.message && (
														<p className="text-xs text-muted-foreground mt-0.5">
															{log.message}
														</p>
													)}
												</div>
											</div>
										);
									})}
								</div>
							)}
						</div>
					);
				})}
			</CardContent>
		</Card>
	);
}

type StepState = "done" | "current" | "todo";

function PublishStep({
	index,
	state,
	title,
	badge,
	action,
	children,
}: Readonly<{
	index: number;
	state: StepState;
	title: string;
	badge?: ReactNode;
	action?: ReactNode;
	children?: ReactNode;
}>) {
	return (
		<li className="grid grid-cols-[32px_minmax(0,1fr)] gap-4">
			<span
				className={cn(
					"grid size-8 place-items-center rounded-full text-sm font-semibold",
					state === "done" && "bg-emerald-500 text-white",
					state === "current" && "bg-primary text-primary-foreground",
					state === "todo" && "bg-muted text-muted-foreground",
				)}
			>
				{state === "done" ? <CheckCircle2 className="size-4" /> : index}
			</span>
			<Card
				className={cn(
					"gap-3 px-5 py-4",
					state === "current" && "border-primary/60",
				)}
			>
				<div className="flex flex-wrap items-center gap-2">
					<h2 className="text-base font-semibold">{title}</h2>
					{badge}
					{action && <div className="ml-auto">{action}</div>}
				</div>
				{children}
			</Card>
		</li>
	);
}

interface AppPublicationPageProps {
	requests: AppPublicationRequestItem[];
	isLoading?: boolean;
	/** The raw query error, so a denial can be told apart from a failure. */
	error?: Error | string | null;
	docsUrl?: string;
	appId: string;
}

/**
 * Publishing: the road from a private project to a store listing, in the order
 * it has to be walked — finish the listing, answer the EU AI Act where it
 * applies, ask for review, read the verdict. Store reviews join once listed.
 */
export function AppPublicationPage({
	requests,
	isLoading,
	error,
	docsUrl = "https://docs.flow-like.com/guides/Apps/visibility/",
	appId,
}: Readonly<AppPublicationPageProps>) {
	const { t } = useTranslation("settings");
	const backend = useBackend();
	const features = useFeatures();
	const permissions = useAppPermissions(appId);
	/** `GET /apps/{id}/publication` is `ensure_permission!(.., Admin)`. */
	const canReadReview = permissions.can(RolePermissions.Admin);
	/** Every `apps/{id}/ai-act/*` route is `ensure_permission!(.., Owner)`. */
	const canAssess = permissions.can(RolePermissions.Owner);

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
	const listing = useListingChecklist(app.data, metadata.data);
	const aiAct = useAiActStatus(appId, app.data?.visibility, canAssess);
	const showWizard = features.data?.ai_act === true && canAssess;

	const header = (
		<div className="flex flex-wrap items-end justify-between gap-3">
			<div className="space-y-1">
				<h1 className="text-2xl font-bold tracking-tight">
					{t("publishingPage.title", "Publishing")}
				</h1>
				<p className="text-sm text-muted-foreground">
					{t(
						"publishingPage.description",
						"Get this project into the store: finish the listing, answer the EU AI Act, then send it for review.",
					)}
				</p>
			</div>
			{app.data?.visibility && (
				<Badge variant="outline">
					{VISIBILITY_META[app.data.visibility]?.title ?? app.data.visibility}
				</Badge>
			)}
		</div>
	);

	if (isLoading || permissions.isLoading || !app.data) {
		return (
			<div className="mx-auto w-full max-w-5xl space-y-6 px-1">
				<Skeleton className="h-8 w-48" />
				<Skeleton className="h-32 w-full" />
				<Skeleton className="h-48 w-full" />
			</div>
		);
	}

	// A denial must not fall through to "No publication requests yet" — that
	// reads as "this app was never submitted", which is the opposite answer.
	if (!canReadReview || isPermissionDenied(error)) {
		return (
			<div className="mx-auto w-full max-w-5xl space-y-6 px-1">
				{header}
				<SectionLockedPanel
					feature={t("publicationReview", "Publication Review")}
					description={t(
						"yourRoleCannotSeeThisProjectsPublicationRequestsOrAuditorFeedback",
						"Your role cannot see this project's publication requests or auditor feedback.",
					)}
					missing={[RolePermissions.Admin]}
					roleName={permissions.roleName}
				/>
			</div>
		);
	}

	const activeRequests = requests.filter(
		(r) => r.status === "pending" || r.status === "on_hold",
	);
	const pastRequests = requests.filter(
		(r) => r.status === "accepted" || r.status === "rejected",
	);
	const listed =
		isOnlineVisibility(app.data.visibility) &&
		app.data.visibility !== IAppVisibility.Prototype;
	const listingComplete = listing.done === listing.total;
	const missing = listing.items.filter((item) => !item.done);
	const assessed = aiAct.hasAssessment && !aiAct.blocked;
	const submitted = activeRequests.length > 0 || listed;

	const steps: {
		key: string;
		state: StepState;
		node: (index: number, state: StepState) => ReactNode;
	}[] = [];

	steps.push({
		key: "listing",
		state: listingComplete ? "done" : "current",
		node: (index, state) => (
			<PublishStep
				key="listing"
				index={index}
				state={state}
				title={t("publishingPage.listing", "Listing")}
				badge={
					<span className="text-sm text-muted-foreground">
						{t(
							"publishingPage.listingProgress",
							"{{done}} of {{total}} complete",
							{
								done: listing.done,
								total: listing.total,
							},
						)}
					</span>
				}
				action={
					!listingComplete && (
						<Button asChild variant="outline" size="sm">
							<Link href={configHref(CONFIG_ROUTES.listing, appId)}>
								{t("publishingPage.finishListing", "Finish listing")}
							</Link>
						</Button>
					)
				}
			>
				<Meter
					value={listing.done}
					total={listing.total}
					tone={listingComplete ? "ok" : "primary"}
					className="max-w-md"
				/>
				{missing.length > 0 && (
					<p className="text-xs text-muted-foreground">
						{t("publishingPage.missing", "Missing: {{items}}", {
							items: missing.map((item) => item.label).join(", "),
						})}
					</p>
				)}
			</PublishStep>
		),
	});

	if (showWizard && aiAct.applicable) {
		steps.push({
			key: "ai-act",
			state: assessed ? "done" : "current",
			node: (index, state) => (
				<PublishStep
					key="ai-act"
					index={index}
					state={state}
					title={t("euAiActAssessment", "EU AI Act assessment")}
					badge={
						aiAct.blocked ? (
							<Badge variant="destructive" className="text-[10px]">
								{t("publishingPage.blocked", "Blocked")}
							</Badge>
						) : aiAct.hasAssessment ? (
							<Badge variant="secondary" className="text-[10px]">
								{aiAct.riskCategory ?? t("publishingPage.assessed", "Assessed")}
							</Badge>
						) : (
							<Badge variant="outline" className="text-[10px]">
								{t("notSubmitted", "Not submitted")}
							</Badge>
						)
					}
				>
					<AppAiActWizard appId={appId} />
				</PublishStep>
			),
		});
	}

	steps.push({
		key: "submit",
		state: submitted ? "done" : "todo",
		node: (index, state) => (
			<PublishStep
				key="submit"
				index={index}
				state={state}
				title={t("publishingPage.sendForReview", "Send for review")}
				action={
					<Button asChild variant="outline" size="sm">
						<Link href={configHref(CONFIG_ROUTES.settings, appId, "access")}>
							{t("publishingPage.chooseVisibility", "Choose visibility")}
						</Link>
					</Button>
				}
			>
				<p className="text-sm text-muted-foreground">
					{t(
						"publishingPage.sendForReviewDescription",
						"Pick Public or Public Request in Settings. Reviews take 1–3 business days.",
					)}
				</p>
			</PublishStep>
		),
	});

	steps.push({
		key: "review",
		state: activeRequests.length > 0 ? "current" : listed ? "done" : "todo",
		node: (index, state) => (
			<PublishStep
				key="review"
				index={index}
				state={state}
				title={t("publishingPage.reviewAndFeedback", "Review and feedback")}
			>
				{error ? (
					<p className="text-sm text-destructive">
						{typeof error === "string"
							? error
							: apiErrorMessage(
									error,
									error.message ||
										t(
											"publicationReviewHistoryCouldNotBeLoaded",
											"Publication review history could not be loaded.",
										),
								)}
					</p>
				) : requests.length === 0 ? (
					<p className="text-sm text-muted-foreground">
						{t(
							"publishingPage.noRequests",
							"No requests yet. The open request, auditor feedback and past decisions show here.",
						)}{" "}
						<a
							href={docsUrl}
							target="_blank"
							rel="noreferrer"
							className="inline-flex items-center gap-1 text-primary hover:underline"
						>
							{t(
								"learnAboutThePublicationProcess",
								"Learn about the publication process",
							)}
							<ExternalLink className="size-3" />
						</a>
					</p>
				) : (
					<div className="space-y-4">
						{activeRequests.map((request) => (
							<ActiveRequest
								key={request.id}
								request={request}
								docsUrl={docsUrl}
							/>
						))}
						{pastRequests.length > 0 && (
							<PastRequests requests={pastRequests} />
						)}
					</div>
				)}
			</PublishStep>
		),
	});

	return (
		<div className="mx-auto flex w-full max-w-5xl flex-col gap-6 px-1 pb-10">
			{header}
			<ol className="flex flex-col gap-4">
				{steps.map((step, i) => step.node(i + 1, step.state))}
			</ol>
			{listed && (
				<section className="space-y-3">
					<h2 className="text-base font-semibold">
						{t("publishingPage.storeReviews", "Store reviews")}
					</h2>
					<AppReviewsSection
						appId={appId}
						onReviewChanged={async () => {
							await app.refetch();
						}}
					/>
				</section>
			)}
		</div>
	);
}
