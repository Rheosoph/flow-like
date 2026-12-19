"use client";

import { useTranslation } from "@flow-like/locales";
import {
	BanIcon,
	CheckIcon,
	HistoryIcon,
	LockKeyholeIcon,
	type LucideIcon,
	MapPinIcon,
	MonitorSmartphoneIcon,
	ShieldOffIcon,
	TimerIcon,
	TimerOffIcon,
	UserRoundIcon,
	UsersRoundIcon,
} from "lucide-react";
import Link from "next/link";
import {
	type ReactNode,
	useCallback,
	useEffect,
	useId,
	useRef,
	useState,
} from "react";
import { useAuth } from "react-oidc-context";
import { useApiAccountId } from "../../hooks/use-api-account-id";
import { useConversation, useSendInboxEntry } from "../../hooks/use-inbox";
import { useUserAvailability } from "../../hooks/use-user-availability";
import { useUserIdentity } from "../../hooks/use-user-lookup";
import {
	SESSION_MS,
	type UserContextInput,
	clearUserContextSessions,
	collectUserContext,
	currentUserContextActivity,
	defaultUserContextInput,
	deniedUserContext,
	grantUserContextSession,
	hasUserContextGrant,
	liveUserContextSession,
	revokeUserContextBody,
	revokeUserContextSession,
	setUserContextAccount,
	trackUserContextCollection,
	userContextSessionInput,
} from "../../lib/bot-user-context";
import { useAssistantSurface } from "../../state/assistant-surface";
import { useAuthStatusStore } from "../../state/backend-state";
import type {
	IUserContextResponse,
	UserContextField,
} from "../../state/backend-state/inbox-state";
import {
	RequestCard,
	RequestCardBody,
	RequestCardFooter,
	RequestCardHeader,
	RequestMark,
	RequestPill,
	type RequestTone,
	requestButtonClass,
} from "../interfaces/chat-default/request-card";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import {
	ApprovalReceipt,
	ReceiptCollapse,
	useSettledFold,
} from "./approval-receipt";
import type { UserContextCardData } from "./user-context-entry";
import { ContextFieldChips, SharedContextValues } from "./user-context-shared";
import { countdownLabel } from "./user-context-values";

// Keep logout revocation active even when no request card is mounted.
useAuthStatusStore.subscribe((state, previous) => {
	if (state.signedIn !== previous.signedIn) clearUserContextSessions();
});

const selectClass = "h-9 w-full rounded-md border bg-background px-2 text-sm";
const labelClass = "block space-y-1";
const captionClass = "text-xs font-medium text-muted-foreground";

/** The consent's fine print: one muted line per term, each with its icon. */
function SharingTerms({
	terms,
}: Readonly<{ terms: readonly { icon: LucideIcon; text: string }[] }>) {
	return (
		<ul className="space-y-1.5 text-xs leading-snug text-muted-foreground">
			{terms.map(({ icon: Icon, text }) => (
				<li key={text} className="flex gap-2">
					<Icon
						className="mt-px size-3.5 shrink-0 text-muted-foreground/70"
						aria-hidden
					/>
					<span className="min-w-0 text-pretty">{text}</span>
				</li>
			))}
		</ul>
	);
}

export function UserContextCard({
	context,
}: Readonly<{ context: UserContextCardData }>) {
	const { request } = context;
	const formId = useId();
	const { t } = useTranslation("bots");
	const auth = useAuth();
	const apiAccountId = useApiAccountId();
	const account = apiAccountId;
	const conversation = useConversation(request.conversation_id).data;
	const availability = useUserAvailability({
		local: conversation?.local,
		enabled: false,
	});
	const proposal = request.status_change;
	const bot = useUserIdentity(request.bot_id);
	const subject = useUserIdentity(request.subject_id);
	const send = useSendInboxEntry();
	const [input, setInput] = useState<UserContextInput>(
		() => userContextSessionInput(request) ?? defaultUserContextInput(),
	);
	const [sent, setSent] = useState<IUserContextResponse>();
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState<string>();
	const [clock, setClock] = useState(Date.now);
	const [foreground, setForeground] = useState(
		() =>
			typeof document !== "undefined" && document.visibilityState === "visible",
	);
	const [revokedHere, setRevokedHere] = useState(false);
	const [granted, setGranted] = useState(() => hasUserContextGrant(request));
	const controller = useRef<AbortController | undefined>(undefined);
	const attempted = useRef(false);
	const response = context.response ?? sent;
	const answer = context.answer ?? sent?.decision;
	const revoked = context.revoked || revokedHere;
	const subjectId = conversation?.local
		? "local"
		: auth.isAuthenticated
			? account
			: undefined;
	const mine = subjectId === request.subject_id;
	const members = conversation?.members
		.map((member) => member.principal_id)
		.sort();
	const audienceMatches =
		conversation?.encryption === "plain" &&
		conversation?.kind === request.audience &&
		JSON.stringify(members) ===
			JSON.stringify([...request.audience_member_ids].sort());
	const expired = clock >= request.expires_at;
	const sessionLive = liveUserContextSession(request, response, revoked, clock);
	const disabled =
		busy || !mine || !audienceMatches || expired || Boolean(answer);
	const fold = useSettledFold(true, Boolean(answer) || expired);
	const focusReceipt = useRef(fold.focusReceipt);
	focusReceipt.current = fold.focusReceipt;
	const authorization = JSON.stringify([
		availability.scope,
		subjectId,
		members,
		auth.isAuthenticated,
		conversation?.encryption,
		conversation?.kind,
		request,
	]);
	const currentAuthorization = useRef(authorization);
	currentAuthorization.current = authorization;
	const currentRequest = useRef(request);
	currentRequest.current = request;

	useEffect(() => {
		setUserContextAccount(`${availability.scope}:${account ?? "signedout"}`);
		setGranted(hasUserContextGrant(request));
	}, [account, availability.scope, request]);

	useEffect(() => {
		const scope = authorization;
		return () => {
			if (scope !== currentAuthorization.current) {
				controller.current?.abort();
				setBusy(false);
			}
		};
	}, [authorization]);

	useEffect(() => {
		const visibility = () =>
			setForeground(document.visibilityState === "visible");
		document.addEventListener("visibilitychange", visibility);
		const timer = setInterval(() => {
			setClock(Date.now());
			setGranted(hasUserContextGrant(currentRequest.current));
		}, 1_000);
		return () => {
			document.removeEventListener("visibilitychange", visibility);
			clearInterval(timer);
			controller.current?.abort();
		};
	}, []);

	const respond = useCallback(
		async (decision: IUserContextResponse["decision"], automatic = false) => {
			if (disabled || !subjectId) return;
			if (proposal && (automatic || decision === "session")) return;
			if (automatic && !hasUserContextGrant(request)) return;
			setBusy(true);
			setError(undefined);
			const abort = new AbortController();
			controller.current = abort;
			const untrack = trackUserContextCollection(request, abort);
			try {
				const response =
					decision === "deny"
						? deniedUserContext(request)
						: await collectUserContext(request, input, {
								subjectId,
								decision,
								activity: currentUserContextActivity(
									useAssistantSurface.getState(),
								),
								signal: abort.signal,
								availability: availability.load,
							});
				if (
					abort.signal.aborted ||
					authorization !== currentAuthorization.current ||
					(automatic && !hasUserContextGrant(request))
				)
					return;
				await send.mutateAsync({
					conversationId: request.conversation_id,
					request: {
						message_id: `uctx_reply_${request.id}`,
						kind: "message",
						envelope: {
							v: 1,
							enc: "none",
							body: {
								text:
									decision === "deny"
										? "Context sharing declined."
										: proposal
											? "Status change approved."
											: "Context shared for this request.",
								reply_to: request.id,
								mentions: [request.bot_id],
								user_context_response: response,
							},
						},
					},
				});
				if (proposal && decision === "once" && conversation?.local) {
					const until = response.values.availability?.until;
					if (typeof until === "number")
						availability.applyLocalStatus(proposal.status, until);
				}
				if (
					abort.signal.aborted ||
					authorization !== currentAuthorization.current ||
					(automatic && !hasUserContextGrant(request))
				)
					return;
				if (proposal && decision === "once") {
					void availability.invalidate().catch(() => {});
				}
				if (decision === "session") {
					if (!automatic) grantUserContextSession(request, input);
					setGranted(true);
				}
				if (decision === "deny") {
					revokeUserContextSession(request);
					setGranted(false);
				}
				if (!automatic) focusReceipt.current();
				setSent(response);
			} catch {
				if (!abort.signal.aborted)
					setError(
						t(
							"context.failed",
							"Couldn't share your context. Check the request and try again.",
						),
					);
			} finally {
				untrack();
				setBusy(false);
			}
		},
		[
			disabled,
			subjectId,
			request,
			input,
			send.mutateAsync,
			t,
			authorization,
			proposal,
			availability.load,
			availability.applyLocalStatus,
			availability.invalidate,
			conversation?.local,
		],
	);

	useEffect(() => {
		if (
			!proposal &&
			!disabled &&
			granted &&
			hasUserContextGrant(request) &&
			!attempted.current &&
			foreground
		) {
			attempted.current = true;
			void respond("session", true);
		}
	}, [disabled, granted, respond, request, foreground, proposal]);

	const change = <Key extends keyof UserContextInput>(
		key: Key,
		value: UserContextInput[Key],
	) => setInput((current) => ({ ...current, [key]: value }));
	const field = (name: UserContextField) => request.fields.includes(name);
	const revoke = async () => {
		revokeUserContextSession(request);
		setGranted(false);
		if (answer !== "session" || revoked) return;
		setError(undefined);
		try {
			await send.mutateAsync({
				conversationId: request.conversation_id,
				request: {
					message_id: `uctx_revoke_${request.id}`,
					kind: "message",
					envelope: { v: 1, enc: "none", body: revokeUserContextBody(request) },
				},
			});
			setRevokedHere(true);
		} catch {
			setError(
				t("context.revokeFailed", "Couldn't revoke session access. Try again."),
			);
		}
	};

	const sessionRevoked = revoked && answer === "session";
	const tone: RequestTone =
		answer === "deny" || sessionRevoked || (!answer && expired)
			? "muted"
			: answer
				? "good"
				: "warning";
	const title = t(
		proposal ? "context.statusTitle" : "context.title",
		proposal
			? "{{bot}} asks {{person}} to confirm a status change"
			: "{{bot}} asks {{person}} to share context",
		{
			bot: bot.label,
			person: mine ? t("context.you", "you") : subject.label,
		},
	);
	const errorLine = error ? (
		<p key="error" role="alert" className="text-xs leading-snug text-critical">
			{error}
		</p>
	) : null;
	const canRevoke = mine && (granted || sessionLive);
	const minutesLeft =
		sessionLive && response
			? Math.max(
					1,
					Math.ceil((response.captured_at + SESSION_MS - clock) / 60_000),
				)
			: undefined;

	if (answer || expired) {
		const status =
			answer === "deny"
				? t("context.declined", "Sharing declined")
				: proposal && answer
					? t("context.statusApplied", "Status change applied")
					: sessionRevoked
						? t("context.revoked", "Session access revoked")
						: answer === "session"
							? t("context.sessionShared", "Shared for this session")
							: answer
								? t("context.shared", "Context shared for this request")
								: t("context.expiredShort", "Request expired");
		const statusIcon = !answer
			? TimerOffIcon
			: answer === "deny"
				? BanIcon
				: sessionRevoked
					? ShieldOffIcon
					: CheckIcon;
		const details: ReactNode[] = [];
		if (response && answer !== "deny")
			details.push(
				<SharedContextValues
					key="values"
					response={response}
					fields={request.fields}
				/>,
			);
		if (canRevoke)
			details.push(
				<div
					key="session"
					className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground"
				>
					{minutesLeft !== undefined && (
						<span className="inline-flex items-center gap-1 tabular-nums">
							<TimerIcon className="size-3.5" aria-hidden />
							{t(
								"context.sessionLeft",
								"Session access for {{minutes}} more min",
								{ minutes: minutesLeft },
							)}
						</span>
					)}
					<button
						type="button"
						onClick={() => void revoke()}
						className="rounded font-medium text-foreground/80 underline-offset-2 outline-none transition-colors hover:text-foreground hover:underline focus-visible:ring-2 focus-visible:ring-primary/40"
					>
						{t("context.revoke", "Revoke session access")}
					</button>
				</div>,
			);
		if (errorLine) details.push(errorLine);
		if (fold.folded)
			return (
				<div
					data-slot="user-context-card"
					className="w-full max-w-prose min-w-0 space-y-1.5 whitespace-normal"
				>
					<ApprovalReceipt
						fold={fold}
						icon={statusIcon}
						tone={tone}
						status={status}
						statusSlot="user-context-answer"
						line={request.purpose}
					/>
					{details.length > 0 && (
						<div className="space-y-2 pl-7">{details}</div>
					)}
				</div>
			);
		return (
			<RequestCard
				tone={tone}
				data-slot="user-context-card"
				className="max-w-prose whitespace-normal"
			>
				<RequestCardHeader
					dense
					tone={tone}
					mark={<RequestMark icon={statusIcon} tone={tone} />}
					eyebrow={status}
					title={title}
					description={
						<p className="leading-relaxed text-pretty">{request.purpose}</p>
					}
					aside={<ReceiptCollapse fold={fold} />}
				/>
				{details.length > 0 && (
					<RequestCardBody dense>{details}</RequestCardBody>
				)}
			</RequestCard>
		);
	}

	const terms = [
		{
			icon: request.audience === "group" ? UsersRoundIcon : LockKeyholeIcon,
			text:
				request.audience === "group"
					? t(
							"context.groupAudience",
							"Shared with everyone in this group and usable in the bot's group replies.",
						)
					: t(
							"context.directAudience",
							"Shared in this direct conversation and usable in the bot's replies.",
						),
		},
		{
			icon: MonitorSmartphoneIcon,
			text: t(
				"context.device",
				"Source: this device ({{platform}}). Context is collected only while this app is open.",
				{
					platform:
						typeof window !== "undefined" && "__TAURI_INTERNALS__" in window
							? t("context.native", "Flow-Like app")
							: t("context.browser", "browser"),
				},
			),
		},
		...(proposal
			? []
			: [
					{
						icon: HistoryIcon,
						text: t(
							"context.onceRetention",
							"Share once: the snapshot is current for up to five minutes and is used for the bot's next answer only. Shared messages remain in this conversation.",
						),
					},
				]),
		...(proposal || !mine
			? []
			: [
					{
						icon: TimerIcon,
						text:
							request.audience === "direct"
								? t(
										"context.sessionAccessDirect",
										"Allow for this session: for up to 30 minutes the bot can keep using what you share in this conversation, and this device answers its new requests for these fields automatically. You can revoke it here at any time.",
									)
								: t(
										"context.sessionAccessGroup",
										"Allow for this session: for up to 30 minutes this device answers the bot's new requests for these fields in this group automatically. You can revoke it here at any time.",
									),
					},
				]),
	];
	const countdown = countdownLabel(request.expires_at, clock);

	return (
		<RequestCard
			tone={tone}
			live
			data-slot="user-context-card"
			className="max-w-prose whitespace-normal"
		>
			<RequestCardHeader
				dense
				tone={tone}
				live
				mark={
					<RequestMark
						icon={field("location") ? MapPinIcon : UserRoundIcon}
						tone={tone}
					/>
				}
				eyebrow={t("context.label", "User context request")}
				title={title}
				description={
					<p className="leading-relaxed text-pretty">{request.purpose}</p>
				}
				aside={
					<RequestPill tone={tone} icon={TimerIcon} className="tabular-nums">
						<span aria-hidden>{countdown}</span>
						<span className="sr-only">
							{t("context.expiresIn", "Expires in {{time}}", {
								time: countdown,
							})}
						</span>
					</RequestPill>
				}
			/>
			<RequestCardBody dense>
				{proposal ? (
					<div className="space-y-1 rounded-lg bg-muted/50 px-3 py-2.5 text-xs leading-snug text-muted-foreground">
						<p className="text-sm leading-snug font-medium text-foreground">
							{t(
								"context.statusProposal",
								"Set status to {{status}} for {{minutes}} minutes",
								{
									status: t(
										`availability.status.${proposal.status}`,
										proposal.status,
									),
									minutes: proposal.duration_minutes,
								},
							)}
						</p>
						<p className="leading-snug">
							{conversation?.local
								? t(
										"context.localStatus",
										"This changes status for this app session and can pause foreground alerts. Your shared status and push notifications on other devices stay as they are.",
									)
								: t(
										"context.publicStatus",
										"Other people will see this status across Flow-Like. It replaces your current manual or calendar status until the timer ends.",
									)}
						</p>
						<p className="leading-snug">
							{proposal.status === "focus"
								? t(
										"context.focusEffect",
										"Focus pauses routine notifications. Your mention and call exceptions still apply.",
									)
								: t(
										"context.statusEffect",
										"This status does not pause notifications.",
									)}
						</p>
					</div>
				) : (
					<ContextFieldChips fields={request.fields} />
				)}
				{mine && (
					<div className="space-y-3 text-sm">
						{field("location") && (
							<>
								<label className={labelClass}>
									<span className={captionClass}>
										{t("context.locationSource", "Location source")}
									</span>
									<select
										className={selectClass}
										value={input.locationMode}
										disabled={busy}
										onChange={(event) =>
											change(
												"locationMode",
												event.target.value as "device" | "manual",
											)
										}
									>
										<option value="device">
											{request.precision === "precise"
												? t("context.precise", "Precise device location")
												: t(
														"context.approximate",
														"Approximate device location (at least 1.5 km)",
													)}
										</option>
										<option value="manual">
											{t("context.manualLocation", "Enter a city or place")}
										</option>
									</select>
								</label>
								{input.locationMode === "manual" && (
									<Input
										aria-label={t("context.place", "City or place")}
										placeholder={t("context.place", "City or place")}
										value={input.place}
										maxLength={200}
										disabled={busy}
										onChange={(event) => change("place", event.target.value)}
									/>
								)}
							</>
						)}
						{field("timezone") && (
							<label className={labelClass} htmlFor={`${formId}-timezone`}>
								<span className={captionClass}>
									{t("context.timezone", "Timezone")}
								</span>
								<Input
									id={`${formId}-timezone`}
									value={input.timezone}
									disabled={busy}
									onChange={(event) => change("timezone", event.target.value)}
									placeholder="Europe/Berlin"
								/>
							</label>
						)}
						{field("locale") && (
							<div className="grid gap-3 sm:grid-cols-2">
								<label className="space-y-1" htmlFor={`${formId}-language`}>
									<span className={captionClass}>
										{t("context.language", "Language")}
									</span>
									<Input
										id={`${formId}-language`}
										value={input.language}
										maxLength={100}
										disabled={busy}
										onChange={(event) => change("language", event.target.value)}
									/>
								</label>
								<label className="space-y-1">
									<span className={captionClass}>
										{t("context.units", "Units")}
									</span>
									<select
										className={selectClass}
										value={input.units}
										disabled={busy}
										onChange={(event) =>
											change(
												"units",
												event.target.value as UserContextInput["units"],
											)
										}
									>
										<option value="unspecified">
											{t("context.unspecified", "No preference")}
										</option>
										<option value="metric">
											{t("context.metric", "Metric")}
										</option>
										<option value="imperial">
											{t("context.imperial", "Imperial")}
										</option>
									</select>
								</label>
							</div>
						)}
						{field("preferences") && (
							<div className="grid gap-3 sm:grid-cols-2">
								<label className="space-y-1" htmlFor={`${formId}-name`}>
									<span className={captionClass}>
										{t("context.name", "Preferred name (optional)")}
									</span>
									<Input
										id={`${formId}-name`}
										value={input.displayName}
										maxLength={100}
										disabled={busy}
										onChange={(event) =>
											change("displayName", event.target.value)
										}
									/>
								</label>
								<label className="space-y-1">
									<span className={captionClass}>
										{t("context.style", "Response style")}
									</span>
									<select
										className={selectClass}
										value={input.responseStyle}
										disabled={busy}
										onChange={(event) =>
											change(
												"responseStyle",
												event.target.value as UserContextInput["responseStyle"],
											)
										}
									>
										<option value="default">
											{t("context.unspecified", "No preference")}
										</option>
										<option value="concise">
											{t("context.concise", "Concise")}
										</option>
										<option value="detailed">
											{t("context.detailed", "Detailed")}
										</option>
									</select>
								</label>
							</div>
						)}
						{field("availability") && !proposal && (
							<>
								<label className={labelClass}>
									<span className={captionClass}>
										{t("context.availabilitySource", "Availability source")}
									</span>
									<select
										className={selectClass}
										value={input.availabilityMode ?? "account"}
										disabled={busy}
										onChange={(event) =>
											change(
												"availabilityMode",
												event.target.value as "account" | "manual",
											)
										}
									>
										<option value="account">
											{t(
												"context.accountAvailability",
												"My current Flow-Like status",
											)}
										</option>
										<option value="manual">
											{t(
												"context.manualAvailability",
												"Enter availability for this answer",
											)}
										</option>
									</select>
								</label>
								{input.availabilityMode === "manual" && (
									<>
										<label className={labelClass}>
											<span className={captionClass}>
												{t("context.availability", "Your availability")}
											</span>
											<select
												className={selectClass}
												value={input.availability}
												disabled={busy}
												onChange={(event) =>
													change(
														"availability",
														event.target
															.value as UserContextInput["availability"],
													)
												}
											>
												<option value="unspecified">
													{t("context.unspecified", "No preference")}
												</option>
												<option value="available">
													{t("context.available", "Available")}
												</option>
												<option value="busy">
													{t("context.busy", "Busy")}
												</option>
												<option value="focus">
													{t("availability.status.focus", "Focus")}
												</option>
												<option value="away">
													{t("context.away", "Away")}
												</option>
											</select>
										</label>
										<Input
											aria-label={t(
												"context.availabilityNote",
												"Availability note (optional)",
											)}
											placeholder={t(
												"context.availabilityNote",
												"Availability note (optional)",
											)}
											value={input.availabilityNote}
											maxLength={300}
											disabled={busy}
											onChange={(event) =>
												change("availabilityNote", event.target.value)
											}
										/>
									</>
								)}
							</>
						)}
						{field("free_busy") && (
							<p className="text-xs leading-snug text-muted-foreground">
								{t(
									"context.freeBusyHint",
									"Share busy time ranges from your linked calendars for up to the next 24 hours. Event details are not included.",
								)}{" "}
								<Link
									href="/account#availability"
									className="font-medium text-foreground/80 underline underline-offset-2 hover:text-foreground"
								>
									{t(
										"context.manageAvailability",
										"Manage availability and calendars",
									)}
								</Link>
							</p>
						)}
						{field("current_context") && (
							<label className={labelClass} htmlFor={`${formId}-activity`}>
								<span className={captionClass}>
									{t(
										"context.activity",
										"Current activity (leave empty to share the open Flow-Like surface)",
									)}
								</span>
								<Input
									id={`${formId}-activity`}
									value={input.activity}
									maxLength={500}
									disabled={busy}
									onChange={(event) => change("activity", event.target.value)}
								/>
								<span className="block text-xs text-muted-foreground">
									{t(
										"context.activityHint",
										"Only surface and selection identifiers are shared. Document contents are not included.",
									)}
								</span>
							</label>
						)}
					</div>
				)}
				<SharingTerms terms={terms} />
			</RequestCardBody>
			{(mine || canRevoke) && (
				<RequestCardFooter
					className="px-3.5 py-2.5"
					start={
						errorLine ??
						(!audienceMatches ? (
							<p className="text-xs leading-snug text-muted-foreground">
								{t(
									"context.changed",
									"The conversation changed. Ask the bot for a new request.",
								)}
							</p>
						) : undefined)
					}
				>
					{mine && (
						<>
							<Button
								variant="ghost"
								size="sm"
								className={requestButtonClass}
								disabled={disabled}
								onClick={() => void respond("deny")}
							>
								{t("context.decline", "Decline")}
							</Button>
							<Button
								variant={proposal ? "default" : "outline"}
								size="sm"
								className={requestButtonClass}
								disabled={disabled}
								onClick={() => void respond("once")}
							>
								{proposal
									? t("context.applyStatus", "Apply status change")
									: t("context.once", "Share once")}
							</Button>
							{!proposal && (
								<Button
									size="sm"
									className={requestButtonClass}
									disabled={disabled}
									onClick={() => void respond("session")}
								>
									{busy
										? t("context.sharing", "Sharing…")
										: t("context.session", "Allow for this session")}
								</Button>
							)}
						</>
					)}
					{canRevoke && (
						<Button
							variant="ghost"
							size="sm"
							className={requestButtonClass}
							onClick={() => void revoke()}
						>
							{t("context.revoke", "Revoke session access")}
						</Button>
					)}
				</RequestCardFooter>
			)}
		</RequestCard>
	);
}
