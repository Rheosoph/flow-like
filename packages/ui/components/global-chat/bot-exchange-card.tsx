"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ArrowRightLeftIcon,
	ClockIcon,
	ExternalLinkIcon,
	ShieldQuestionIcon,
	XCircleIcon,
} from "lucide-react";
import { cn } from "../../lib/utils";
import type { BotExchangeEntry, BotExchangeView } from "./bot-exchange";

const ICONS = {
	answered: ArrowRightLeftIcon,
	pending: ClockIcon,
	waiting: ShieldQuestionIcon,
	denied: XCircleIcon,
	error: XCircleIcon,
} as const;

function ExchangeLink({
	conversationId,
	onOpen,
}: Readonly<{
	conversationId: string;
	onOpen: (conversationId: string) => void;
}>) {
	const { t } = useTranslation("bots");
	return (
		<button
			type="button"
			onClick={() => onOpen(conversationId)}
			className="inline-flex w-fit items-center gap-1.5 rounded text-xs text-muted-foreground underline-offset-2 outline-none hover:text-foreground hover:underline focus-visible:ring-2 focus-visible:ring-primary/40"
		>
			<ExternalLinkIcon className="size-3" aria-hidden />
			{t("exchange.open", "Open the full exchange")}
		</button>
	);
}

/** "Scout asked Ledger … · Ledger answered …" with the state of an exchange between two bots. */
export function BotExchangeCard({
	exchange,
	onOpen,
}: Readonly<{
	exchange: BotExchangeView;
	onOpen?: (conversationId: string) => void;
}>) {
	const { t } = useTranslation("bots");
	const Icon = ICONS[exchange.state];
	const waiting = exchange.state === "waiting";
	const vars = {
		caller: exchange.callerName || t("exchange.thisBot", "This bot"),
		callee: exchange.calleeName,
	};
	const headline = {
		answered: t("exchange.answered", "{{caller}} asked {{callee}}", vars),
		pending: t(
			"exchange.pending",
			"{{caller}} asked {{callee}} · waiting for the answer",
			vars,
		),
		waiting: t(
			"exchange.waiting",
			"{{caller}} wants to ask {{callee}} · needs your permission",
			vars,
		),
		denied: t(
			"exchange.denied",
			"{{caller}} was not allowed to ask {{callee}}",
			vars,
		),
		error: t("exchange.error", "{{caller}} could not ask {{callee}}", vars),
	}[exchange.state];
	return (
		<section
			aria-label={headline}
			data-state={exchange.state}
			className="mt-0.5 grid min-w-0 gap-1 text-[12.5px] leading-5"
		>
			<p
				className={cn(
					"flex min-w-0 items-center gap-1.5",
					waiting ? "font-medium text-foreground/90" : "text-muted-foreground",
				)}
			>
				<Icon
					className={cn(
						"size-3 shrink-0",
						waiting ? "text-primary" : "opacity-70",
					)}
					aria-hidden
				/>
				<span className="min-w-0 truncate">{headline}</span>
			</p>
			{(exchange.question || exchange.answer) && (
				<div className="grid gap-1 border-l border-border pl-3">
					{exchange.question && (
						<p className="line-clamp-3 text-muted-foreground">
							{exchange.question}
						</p>
					)}
					{exchange.answer && (
						<div>
							<span className="block text-xs text-muted-foreground/70">
								{t("exchange.answeredBy", "{{callee}} answered", vars)}
							</span>
							<p className="whitespace-pre-wrap text-foreground/85">
								{exchange.answer}
							</p>
						</div>
					)}
				</div>
			)}
			{exchange.note && (
				<p className="text-xs text-muted-foreground">{exchange.note}</p>
			)}
			{exchange.conversationId && onOpen && (
				<ExchangeLink
					conversationId={exchange.conversationId}
					onOpen={onOpen}
				/>
			)}
		</section>
	);
}

/** The exchange conversations listed under a bot; the owner reads them, nothing is sent from here. */
export function BotExchangeList({
	entries,
	nameOf,
	onOpen,
}: Readonly<{
	entries: ReadonlyArray<BotExchangeEntry>;
	nameOf: (botId: string) => string;
	onOpen: (conversationId: string) => void;
}>) {
	const { t } = useTranslation("bots");
	if (entries.length === 0) {
		return (
			<p className="text-sm text-muted-foreground">
				{t("exchange.none", "This bot has not talked to your other bots yet.")}
			</p>
		);
	}
	return (
		<ul className="flex flex-col gap-1">
			{entries.map((entry) => (
				<li key={entry.id}>
					<button
						type="button"
						onClick={() => onOpen(entry.id)}
						className="flex w-full items-center gap-2 rounded-lg px-2 py-2 text-left text-sm hover:bg-muted"
					>
						<ArrowRightLeftIcon className="size-4 shrink-0" aria-hidden />
						<span className="min-w-0 flex-1 truncate">
							{t("exchange.with", "With {{name}}", {
								name: nameOf(entry.otherBotId),
							})}
						</span>
						<span className="text-xs text-muted-foreground">
							{t("exchange.readOnly", "Read only")}
						</span>
					</button>
				</li>
			))}
		</ul>
	);
}
