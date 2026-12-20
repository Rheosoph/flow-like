"use client";

import { useTranslation } from "@flow-like/locales";
import { CheckIcon, CopyIcon, InboxIcon } from "lucide-react";
import { useMemo, useState } from "react";
import {
	useBotMailAddress,
	useBotMailThread,
	useBotMailThreads,
} from "../../../hooks/use-bots";
import { formatAbsoluteDateTime, formatMoment } from "../../../lib/date";
import { cn } from "../../../lib/utils";
import type {
	IBot,
	IBotMailThread,
} from "../../../state/backend-state/bot-state";
import { useCopy } from "../../settings/devices/primitives/use-copy";
import { Button } from "../../ui/button";
import { Skeleton } from "../../ui/skeleton";
import { UserAvatar } from "../../ui/user-avatar";
import { PanelPageBar } from "../bot-panel-rows";
import { SwipeBackLayer } from "../swipe-back-layer";
import { MailMessage, type MailOwner } from "./mail-message";
import {
	botMailView,
	mailPeople,
	personInitials,
	plainSnippet,
} from "./mail-model";

function ListState({
	children,
	action,
}: Readonly<{
	children: string;
	action?: { label: string; onClick: () => void };
}>) {
	return (
		<div className="flex flex-col items-center gap-3 px-6 pt-10 text-center">
			<InboxIcon className="size-8 text-muted-foreground/60" aria-hidden />
			<p className="text-sm text-muted-foreground">{children}</p>
			{action && (
				<Button
					type="button"
					variant="outline"
					size="sm"
					onClick={action.onClick}
				>
					{action.label}
				</Button>
			)}
		</div>
	);
}

function RowsLoading() {
	return (
		<div className="flex flex-col gap-1 px-4 pt-2" aria-hidden>
			{[0, 1, 2].map((row) => (
				<div key={row} className="flex items-start gap-3 py-3">
					<Skeleton className="size-10 shrink-0 rounded-full" />
					<div className="flex flex-1 flex-col gap-2 pt-1">
						<Skeleton className="h-3.5 w-1/2" />
						<Skeleton className="h-3 w-3/4" />
						<Skeleton className="h-3 w-full" />
					</div>
				</div>
			))}
		</div>
	);
}

function AddressBar({ address }: Readonly<{ address: string }>) {
	const { t } = useTranslation("bots");
	const { copied, copy } = useCopy();
	const label = copied
		? t("panel.mail.copied", "Copied")
		: t("panel.mail.copyAddress", "Copy the address");
	return (
		<div className="mx-4 mb-1 flex items-center gap-2 rounded-xl bg-muted/60 py-1 pr-1 pl-3">
			<span className="min-w-0 flex-1 truncate font-mono text-[0.8125rem]">
				{address}
			</span>
			<Button
				type="button"
				variant="ghost"
				size="icon"
				className="size-8 shrink-0 rounded-full"
				aria-label={label}
				title={label}
				onClick={() => void copy(address)}
			>
				{copied ? <CheckIcon aria-hidden /> : <CopyIcon aria-hidden />}
			</Button>
		</div>
	);
}

/** Who else is on a thread: everyone but the bot itself. */
function others(thread: IBotMailThread, own?: string | null): string[] {
	const self = own?.toLowerCase();
	const rest = thread.participants.filter((email) => email !== self);
	return rest.length > 0 ? rest : thread.participants;
}

export function ThreadRow({
	thread,
	own,
	onOpen,
}: Readonly<{
	thread: IBotMailThread;
	own?: string | null;
	onOpen: () => void;
}>) {
	const { t } = useTranslation("bots");
	const people = others(thread, own);
	const first = mailPeople(people[0])[0];
	const unread = thread.unread > 0;
	return (
		<li>
			<button
				type="button"
				data-slot="bot-mail-thread"
				onClick={onOpen}
				className="flex w-full min-w-0 items-start gap-3 rounded-xl px-3 py-3 text-left transition-colors hover:bg-muted/60 focus-visible:bg-muted/60 focus-visible:outline-none"
			>
				<span className="relative shrink-0">
					<UserAvatar
						initials={first ? personInitials(first) : "?"}
						label={people[0] ?? ""}
						size={40}
					/>
					{unread && (
						<span
							className="absolute -top-0.5 -left-0.5 size-3 rounded-full border-2 border-background bg-primary"
							aria-label={t("panel.mail.unread", "{{count}} unread", {
								count: thread.unread,
							})}
							role="img"
						/>
					)}
				</span>
				<span className="flex min-w-0 flex-1 flex-col gap-0.5">
					<span className="flex items-baseline gap-2">
						<span
							className={cn(
								"min-w-0 flex-1 truncate text-sm",
								unread ? "font-semibold" : "font-medium",
							)}
						>
							{people.join(", ")}
						</span>
						{thread.message_count > 1 && (
							<span className="shrink-0 text-xs text-muted-foreground tabular-nums">
								{thread.message_count}
							</span>
						)}
						<time
							className="shrink-0 text-xs text-muted-foreground"
							dateTime={thread.last_message_at}
							title={formatAbsoluteDateTime(thread.last_message_at)}
						>
							{formatMoment(thread.last_message_at)}
						</time>
					</span>
					<span
						className={cn(
							"truncate text-[0.8125rem]",
							unread ? "font-medium text-foreground" : "text-foreground/90",
						)}
					>
						{thread.subject || t("panel.mail.noSubject", "(no subject)")}
					</span>
					{thread.last_snippet && (
						<span className="line-clamp-2 text-[0.8125rem] text-muted-foreground">
							{plainSnippet(thread.last_snippet)}
						</span>
					)}
				</span>
			</button>
		</li>
	);
}

/** A thread's mails, oldest first: the newest open, the earlier ones folded to a line each. */
function ThreadMails({
	bot,
	thread,
	owner,
}: Readonly<{ bot: IBot; thread: IBotMailThread; owner: MailOwner }>) {
	const { t } = useTranslation("bots");
	const view = useBotMailThread(bot.id, thread.id);
	const mails = useMemo(
		() => (view.data?.mails ?? []).map(botMailView),
		[view.data],
	);
	const [unfolded, setUnfolded] = useState<ReadonlySet<string>>(new Set());
	const last = mails.at(-1)?.id;
	if (view.isLoading) {
		return (
			<div className="flex flex-col gap-3 px-4 pt-4" aria-hidden>
				<div className="flex items-center gap-3">
					<Skeleton className="size-10 rounded-full" />
					<Skeleton className="h-4 w-40" />
				</div>
				<Skeleton className="h-32 w-full rounded-lg" />
			</div>
		);
	}
	if (view.isError) {
		return (
			<ListState
				action={{
					label: t("panel.mail.retry", "Try again"),
					onClick: () => view.refetch(),
				}}
			>
				{t("panel.mail.threadFailed", "Couldn't load this conversation.")}
			</ListState>
		);
	}
	return (
		<ol className="flex flex-col divide-y">
			{mails.map((mail) => (
				<li key={mail.id}>
					<MailMessage
						mail={mail}
						owner={owner}
						folded={mail.id !== last && !unfolded.has(mail.id)}
						onUnfold={() => setUnfolded((open) => new Set(open).add(mail.id))}
					/>
				</li>
			))}
		</ol>
	);
}

function ThreadLayer({
	bot,
	thread,
	owner,
	onBack,
}: Readonly<{
	bot: IBot;
	thread: IBotMailThread;
	owner: MailOwner;
	onBack: () => void;
}>) {
	const { t } = useTranslation("bots");
	const mailLabel = t("workspace.tabs.mail", "Mail");
	return (
		<SwipeBackLayer onBack={onBack} className="bg-background">
			{(back) => (
				<div
					data-slot="bot-mail-thread-view"
					className="flex h-full min-h-0 flex-col"
				>
					<PanelPageBar
						back={mailLabel}
						backLabel={t("panel.mail.back", "Back to threads")}
						onBack={back}
					/>
					<div className="min-h-0 flex-1 overflow-y-auto overscroll-contain pb-8">
						<header className="px-4 pt-1 pb-2">
							<h3 className="text-xl leading-snug font-semibold text-balance wrap-break-word">
								{thread.subject || t("panel.mail.noSubject", "(no subject)")}
							</h3>
							{thread.message_count > 1 && (
								<p className="mt-0.5 text-[0.8125rem] text-muted-foreground">
									{t("panel.mail.messages", "{{count}} messages", {
										count: thread.message_count,
									})}
								</p>
							)}
						</header>
						<ThreadMails bot={bot} thread={thread} owner={owner} />
					</div>
				</div>
			)}
		</SwipeBackLayer>
	);
}

/**
 * The bot's mail: its address to copy, then its threads, newest first. A thread opens over the
 * list with every mail in it as the sender wrote it, its people and its files.
 */
export function BotMailPane({
	bot,
	name,
}: Readonly<{ bot: IBot; name: string }>) {
	const { t } = useTranslation("bots");
	const threads = useBotMailThreads(bot.id);
	const address = useBotMailAddress(bot.id);
	const [openId, setOpenId] = useState<string | null>(null);
	const own = address.data?.address ?? null;
	const owner = useMemo<MailOwner>(
		() => ({ name, appearance: bot.appearance, address: own }),
		[name, bot.appearance, own],
	);
	const open = threads.data?.find((thread) => thread.id === openId);
	return (
		<div data-slot="bot-mail-pane" className="flex min-h-0 flex-1 flex-col">
			<div className="min-h-0 flex-1 overflow-y-auto overscroll-contain pt-1 pb-8">
				{own && <AddressBar address={own} />}
				{threads.isLoading ? (
					<RowsLoading />
				) : threads.isError ? (
					<ListState
						action={{
							label: t("panel.mail.retry", "Try again"),
							onClick: () => threads.refetch(),
						}}
					>
						{t("panel.mail.loadFailed", "Couldn't load the mail.")}
					</ListState>
				) : threads.data?.length ? (
					<ul className="flex flex-col px-1">
						{threads.data.map((thread) => (
							<ThreadRow
								key={thread.id}
								thread={thread}
								own={own}
								onOpen={() => setOpenId(thread.id)}
							/>
						))}
					</ul>
				) : (
					<ListState>
						{own
							? t(
									"panel.mail.empty",
									"No mail yet. Mail sent to the address shows up here.",
								)
							: t(
									"panel.mail.emptyNoAddress",
									"Claim an address in Details to let the bot receive mail.",
								)}
					</ListState>
				)}
			</div>
			{open && (
				<ThreadLayer
					key={open.id}
					bot={bot}
					thread={open}
					owner={owner}
					onBack={() => setOpenId(null)}
				/>
			)}
		</div>
	);
}
