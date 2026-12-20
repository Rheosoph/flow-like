"use client";

import { useTranslation } from "@flow-like/locales";
import { CheckIcon, Loader2Icon, XIcon } from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { toast } from "sonner";
import {
	useBotMailAddress,
	useCheckBotMailAddress,
	useClaimBotMailAddress,
	useNewBotMailDomain,
	useReleaseBotMailAddress,
} from "../../hooks/use-bots";
import { getErrorMessage } from "../../lib/error-message";
import type { IBot } from "../../state/backend-state/bot-state";
import { Button } from "../ui/button";
import { Input } from "../ui/input";

const ALIAS_PATTERN = /^[a-z0-9](?:[a-z0-9-]{1,62})[a-z0-9]$/;
const CHECK_DELAY_MS = 350;

/** Whether the bot is on an account and has the email ability on. */
export function offersEmail(bot: IBot): boolean {
	return !bot.local && bot.capabilities.includes("email");
}

type Availability = "idle" | "checking" | "free" | "taken";

/** `botId` is `null` for a bot about to be created. */
function useAliasAvailability(
	botId: string | null,
	alias: string,
	current?: string,
) {
	const check = useCheckBotMailAddress();
	const [state, setState] = useState<{
		status: Availability;
		reason?: string | null;
	}>({ status: "idle" });
	useEffect(() => {
		const value = alias.trim().toLowerCase();
		if (!value || value === current || !ALIAS_PATTERN.test(value)) {
			setState({ status: "idle" });
			return;
		}
		setState({ status: "checking" });
		let cancelled = false;
		const timer = setTimeout(() => {
			check(botId, value)
				.then((result) => {
					if (cancelled) return;
					setState({
						status: result.available ? "free" : "taken",
						reason: "reason" in result ? result.reason : undefined,
					});
				})
				.catch(() => !cancelled && setState({ status: "idle" }));
		}, CHECK_DELAY_MS);
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	}, [alias, botId, check, current]);
	return state;
}

/** Claim, change and release the bot's own address in the Details tab. */
export function BotEmailAddress({
	botId,
	heading = true,
}: Readonly<{ botId: string; heading?: boolean }>) {
	const { t } = useTranslation("bots");
	const address = useBotMailAddress(botId);
	const claim = useClaimBotMailAddress();
	const release = useReleaseBotMailAddress();
	const [alias, setAlias] = useState("");
	const current = address.data?.alias ?? undefined;
	const availability = useAliasAvailability(botId, alias, current);
	const domain = address.data?.domain;
	if (address.data && !address.data.configured) return null;
	const value = alias.trim().toLowerCase();
	const canClaim =
		ALIAS_PATTERN.test(value) &&
		value !== current &&
		availability.status === "free" &&
		!claim.isPending;
	const submit = () =>
		claim.mutate(
			{ botId: botId, alias: value },
			{
				onSuccess: () => {
					setAlias("");
					toast.success(t("panel.mail.claimed", "Email address saved"));
				},
				onError: (error) => toast.error(getErrorMessage(error)),
			},
		);
	return (
		<section
			data-slot="bot-email-address"
			className="flex flex-col gap-2.5"
			aria-label={t("panel.mail.addressTitle", "Email address")}
		>
			{heading && (
				<h3 className="text-sm font-medium">
					{t("panel.mail.addressTitle", "Email address")}
				</h3>
			)}
			{address.data?.address ? (
				<div className="flex items-center justify-between gap-2 rounded-lg border bg-muted/40 px-3 py-2">
					<span className="min-w-0 truncate font-mono text-sm">
						{address.data.address}
					</span>
					<Button
						type="button"
						variant="ghost"
						size="sm"
						className="h-7 shrink-0 text-xs"
						disabled={release.isPending}
						onClick={() =>
							release.mutate(
								{ botId: botId },
								{ onError: (error) => toast.error(getErrorMessage(error)) },
							)
						}
					>
						{t("panel.mail.release", "Release")}
					</Button>
				</div>
			) : (
				<p className="text-xs text-muted-foreground">
					{t(
						"panel.mail.noAddress",
						"Pick a name and the bot gets its own address. Mail to it wakes the bot; the bot answers with its email tools.",
					)}
				</p>
			)}
			<AliasInput alias={alias} domain={domain} onChange={setAlias}>
				<Button
					type="button"
					size="sm"
					className="h-8 shrink-0"
					disabled={!canClaim}
					onClick={submit}
				>
					{claim.isPending ? (
						<Loader2Icon className="animate-spin" aria-hidden />
					) : address.data?.address ? (
						t("panel.mail.change", "Change")
					) : (
						t("panel.mail.claim", "Claim")
					)}
				</Button>
			</AliasInput>
			<AvailabilityHint availability={availability} alias={value} />
			<BotEmailLocalNote />
		</section>
	);
}

/**
 * Picks the address of a bot that doesn't exist yet; the editor claims it right after creating
 * the bot. Renders nothing where a new bot can't get one.
 */
export function BotPendingEmailAddress({
	alias,
	onChange,
}: Readonly<{ alias: string; onChange: (alias: string) => void }>) {
	const { t } = useTranslation("bots");
	const mailDomain = useNewBotMailDomain();
	const availability = useAliasAvailability(null, alias);
	if (!mailDomain.data?.configured) return null;
	return (
		<section
			data-slot="bot-pending-email-address"
			className="flex flex-col gap-2.5"
			aria-label={t("panel.mail.addressTitle", "Email address")}
		>
			<h3 className="text-sm font-medium">
				{t("panel.mail.addressTitle", "Email address")}
			</h3>
			<p className="text-xs text-muted-foreground">
				{t(
					"panel.mail.noAddress",
					"Pick a name and the bot gets its own address. Mail to it wakes the bot; the bot answers with its email tools.",
				)}
			</p>
			<AliasInput
				alias={alias}
				domain={mailDomain.data.domain}
				onChange={onChange}
			/>
			<AvailabilityHint
				availability={availability}
				alias={alias.trim().toLowerCase()}
			/>
		</section>
	);
}

export function BotEmailLocalNote() {
	const { t } = useTranslation("bots");
	return (
		<p className="text-xs text-muted-foreground">
			{t(
				"panel.mail.localNote",
				"Bots that only live on this computer have no address; move the bot to your account to give it one.",
			)}
		</p>
	);
}

function AliasInput({
	alias,
	domain,
	onChange,
	children,
}: Readonly<{
	alias: string;
	domain?: string | null;
	onChange: (alias: string) => void;
	/** After the domain, such as the Claim button. */
	children?: ReactNode;
}>) {
	const { t } = useTranslation("bots");
	return (
		<div className="flex items-center gap-1.5">
			<Input
				value={alias}
				onChange={(event) => onChange(event.target.value)}
				placeholder={t("panel.mail.aliasPlaceholder", "name")}
				aria-label={t("panel.mail.aliasLabel", "Address name")}
				className="h-8 font-mono text-xs"
				maxLength={64}
			/>
			{domain && (
				<span className="shrink-0 text-xs text-muted-foreground">
					@{domain}
				</span>
			)}
			{children}
		</div>
	);
}

function AvailabilityHint({
	availability,
	alias,
}: Readonly<{
	availability: { status: Availability; reason?: string | null };
	alias: string;
}>) {
	const { t } = useTranslation("bots");
	if (!alias) return null;
	if (!ALIAS_PATTERN.test(alias)) {
		return (
			<p className="text-xs text-muted-foreground">
				{t(
					"panel.mail.aliasRules",
					"3-64 letters, numbers or hyphens; start and end with a letter or number.",
				)}
			</p>
		);
	}
	if (availability.status === "checking") {
		return (
			<p className="text-xs text-muted-foreground">
				{t("panel.mail.checking", "Checking...")}
			</p>
		);
	}
	if (availability.status === "free") {
		return (
			<p className="flex items-center gap-1 text-xs text-muted-foreground">
				<CheckIcon className="size-3.5" aria-hidden />
				{t("panel.mail.available", "Available")}
			</p>
		);
	}
	if (availability.status === "taken") {
		return (
			<p className="flex items-center gap-1 text-xs text-destructive">
				<XIcon className="size-3.5" aria-hidden />
				{availability.reason ?? t("panel.mail.taken", "Not available")}
			</p>
		);
	}
	return null;
}
