"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ChevronDownIcon,
	PaperclipIcon,
	ShieldAlertIcon,
	ShieldCheckIcon,
} from "lucide-react";
import { Fragment, type ReactNode, useId, useState } from "react";
import { formatAbsoluteDateTime, formatMoment } from "../../../lib/date";
import { cn } from "../../../lib/utils";
import { BotAvatar } from "../../bots/bot-avatar";
import type { BotAppearance } from "../../bots/types";
import { UserAvatar } from "../../ui/user-avatar";
import { MailAttachmentList } from "./mail-attachments";
import { MailBody, showsHtml } from "./mail-body";
import {
	type MailPerson,
	type MailView,
	personAddress,
	personInitials,
	personName,
	plainSnippet,
} from "./mail-model";

/** The bot whose mailbox this is: it signs its own mail and is who received mail went to. */
export interface MailOwner {
	readonly name: string;
	readonly appearance?: BotAppearance;
	/** Its address, to say "to Scout" instead of repeating it. */
	readonly address?: string | null;
}

function Sender({
	mail,
	owner,
	size,
}: Readonly<{ mail: MailView; owner?: MailOwner; size: number }>) {
	if (mail.direction === "out" && owner) {
		return (
			<BotAvatar
				appearance={owner.appearance}
				size={size}
				decorative
				className="shrink-0"
			/>
		);
	}
	const sender = mail.from[0];
	return (
		<UserAvatar
			initials={sender ? personInitials(sender) : "?"}
			label={sender ? personName(sender) : ""}
			size={size}
			className="shrink-0"
		/>
	);
}

/** The bot's own mail carries its bare address; the reader puts its name to it. */
function signedBy(mail: MailView, owner: MailOwner): readonly MailPerson[] {
	if (mail.from.length === 0) {
		return owner.address ? [{ name: owner.name, email: owner.address }] : [];
	}
	return mail.from.map((person) =>
		person.name ? person : { name: owner.name, email: person.email },
	);
}

function senderName(mail: MailView, owner?: MailOwner): string {
	if (mail.direction === "out" && owner) return owner.name;
	const sender = mail.from[0];
	return sender ? personName(sender) : "";
}

function useRecipientLine(mail: MailView, owner?: MailOwner): string {
	const { t } = useTranslation("bots");
	const own = owner?.address?.toLowerCase();
	const name = (person: MailPerson) =>
		own && owner && person.email.toLowerCase() === own
			? owner.name
			: personName(person);
	const to = mail.to.map(name);
	if (to.length === 0 && mail.deliveredTo) to.push(mail.deliveredTo);
	const parts = [
		to.length > 0 &&
			t("panel.mail.toLine", "to {{list}}", { list: to.join(", ") }),
		mail.cc.length > 0 &&
			t("panel.mail.ccLine", "cc {{list}}", {
				list: mail.cc.map(name).join(", "),
			}),
	];
	return parts.filter(Boolean).join(" · ");
}

function DetailRow({
	term,
	children,
}: Readonly<{ term: string; children: ReactNode }>) {
	return (
		<>
			<dt className="text-muted-foreground">{term}</dt>
			<dd className="min-w-0 wrap-break-word">{children}</dd>
		</>
	);
}

function People({ people }: Readonly<{ people: readonly MailPerson[] }>) {
	return people.map((person, index) => (
		<Fragment key={`${person.email}-${index}`}>
			{index > 0 && ", "}
			<bdi>{personAddress(person)}</bdi>
		</Fragment>
	));
}

function MailDetails({
	id,
	mail,
	owner,
}: Readonly<{ id: string; mail: MailView; owner?: MailOwner }>) {
	const { t } = useTranslation("bots");
	const from =
		mail.direction === "out" && owner ? signedBy(mail, owner) : mail.from;
	const ShieldIcon = mail.authenticated ? ShieldCheckIcon : ShieldAlertIcon;
	return (
		<dl
			id={id}
			className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded-lg bg-muted/50 px-3 py-2.5 text-[0.8125rem]"
		>
			{from.length > 0 && (
				<DetailRow term={t("crew.note.mail.from", "From")}>
					<People people={from} />
				</DetailRow>
			)}
			{mail.to.length > 0 && (
				<DetailRow term={t("crew.note.mail.to", "To")}>
					<People people={mail.to} />
				</DetailRow>
			)}
			{mail.cc.length > 0 && (
				<DetailRow term={t("crew.note.mail.cc", "Cc")}>
					<People people={mail.cc} />
				</DetailRow>
			)}
			{mail.deliveredTo && (
				<DetailRow term={t("panel.mail.deliveredTo", "Delivered to")}>
					<bdi className="font-mono">{mail.deliveredTo}</bdi>
				</DetailRow>
			)}
			<DetailRow term={t("panel.mail.date", "Date")}>
				<time dateTime={mail.at}>{formatAbsoluteDateTime(mail.at)}</time>
			</DetailRow>
			{mail.direction === "in" && (
				<DetailRow term={t("panel.mail.security", "Sender")}>
					<span
						className={cn(
							"inline-flex items-start gap-1.5",
							!mail.authenticated && "text-destructive",
						)}
					>
						<ShieldIcon className="mt-0.5 size-3.5 shrink-0" aria-hidden />
						{mail.authenticated
							? t("crew.note.mail.verified", "The sender's domain is verified")
							: t(
									"crew.note.mail.unverified",
									"The sender's domain is not verified; the mail may not come from who it claims",
								)}
					</span>
				</DetailRow>
			)}
		</dl>
	);
}

/** The files a reader lists; pictures the HTML shows in place stay in it. */
function listedAttachments(mail: MailView) {
	if (!showsHtml(mail)) return mail.attachments;
	return mail.attachments.filter(
		(attachment) => !(attachment.embedded && attachment.contentId),
	);
}

/** One mail of a thread folded to a line: who, its first words and when. */
function FoldedMail({
	mail,
	owner,
	onOpen,
}: Readonly<{ mail: MailView; owner?: MailOwner; onOpen: () => void }>) {
	return (
		<button
			type="button"
			data-slot="mail-folded"
			onClick={onOpen}
			className="flex w-full min-w-0 items-center gap-3 px-4 py-3 text-left transition-colors hover:bg-muted/50 focus-visible:bg-muted/50 focus-visible:outline-none"
		>
			<Sender mail={mail} owner={owner} size={32} />
			<span className="flex min-w-0 flex-1 flex-col">
				<span className="flex items-baseline gap-2">
					<span className="min-w-0 flex-1 truncate text-sm font-medium">
						{senderName(mail, owner)}
					</span>
					{mail.attachments.length > 0 && (
						<PaperclipIcon
							className="size-3.5 shrink-0 self-center text-muted-foreground"
							aria-hidden
						/>
					)}
					<time
						className="shrink-0 text-xs text-muted-foreground"
						dateTime={mail.at}
					>
						{formatMoment(mail.at)}
					</time>
				</span>
				<span className="truncate text-[0.8125rem] text-muted-foreground">
					{plainSnippet(mail.text)}
				</span>
			</span>
		</button>
	);
}

/**
 * One mail in full: the sender and when at the top, to whom on the line below with every
 * address behind it, a warning when the sender couldn't be verified, then the mail and its files.
 */
export function MailMessage({
	mail,
	owner,
	folded = false,
	onUnfold,
	detailsShown = false,
}: Readonly<{
	mail: MailView;
	owner?: MailOwner;
	folded?: boolean;
	onUnfold?: () => void;
	/** Opens with every address shown, where the mail is looked at for its headers. */
	detailsShown?: boolean;
}>) {
	const { t } = useTranslation("bots");
	const detailsId = useId();
	const [details, setDetails] = useState(detailsShown);
	const recipients = useRecipientLine(mail, owner);
	const name = senderName(mail, owner);
	if (folded && onUnfold) {
		return <FoldedMail mail={mail} owner={owner} onOpen={onUnfold} />;
	}
	const detailsLabel = details
		? t("panel.mail.hideDetails", "Hide details")
		: t("panel.mail.showDetails", "Show details");
	return (
		<article
			data-slot="bot-mail-item"
			data-direction={mail.direction}
			className="@container flex min-w-0 flex-col gap-3 px-4 py-4"
		>
			<header className="flex min-w-0 items-start gap-3">
				<Sender mail={mail} owner={owner} size={40} />
				<div className="flex min-w-0 flex-1 flex-col">
					<div className="flex items-baseline gap-2">
						<span className="min-w-0 flex-1 truncate text-[0.9375rem] font-semibold">
							{name}
						</span>
						<time
							className="shrink-0 text-xs text-muted-foreground"
							dateTime={mail.at}
							title={formatAbsoluteDateTime(mail.at)}
						>
							{formatMoment(mail.at)}
						</time>
					</div>
					<button
						type="button"
						className="flex min-w-0 items-center gap-1 self-start rounded text-left text-[0.8125rem] text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
						aria-expanded={details}
						aria-controls={detailsId}
						aria-label={detailsLabel}
						title={detailsLabel}
						onClick={() => setDetails((open) => !open)}
					>
						<span className="truncate">{recipients || detailsLabel}</span>
						<ChevronDownIcon
							className={cn(
								"size-3.5 shrink-0 transition-transform",
								details && "rotate-180",
							)}
							aria-hidden
						/>
					</button>
				</div>
			</header>
			{details && <MailDetails id={detailsId} mail={mail} owner={owner} />}
			{mail.direction === "in" && !mail.authenticated && (
				<p className="flex items-start gap-2 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-[0.8125rem] text-destructive">
					<ShieldAlertIcon className="mt-0.5 size-4 shrink-0" aria-hidden />
					{t(
						"panel.mail.unverified",
						"The sender could not be verified. It may be spoofed.",
					)}
				</p>
			)}
			<MailBody
				mail={mail}
				title={t("panel.mail.frameTitle", "Mail from {{sender}}", {
					sender: name,
				})}
			/>
			<MailAttachmentList attachments={listedAttachments(mail)} />
		</article>
	);
}
