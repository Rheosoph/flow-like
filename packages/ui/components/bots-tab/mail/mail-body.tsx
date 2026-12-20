"use client";

import { useTranslation } from "@flow-like/locales";
import { EllipsisIcon, ImageOffIcon } from "lucide-react";
import {
	Fragment,
	type ReactNode,
	Suspense,
	lazy,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { openExternalUrl } from "../../../lib/open-external";
import type { IBotMailFile } from "../../../state/backend-state/bot-state";
import { Button } from "../../ui/button";
import { Skeleton } from "../../ui/skeleton";
import {
	MAIL_FRAME_SANDBOX,
	askMailFrame,
	mailHtmlDocument,
	mailHtmlSupported,
	normalizeContentId,
	readMailFrameMessage,
} from "./mail-html";
import { type MailView, splitQuoted } from "./mail-model";
import {
	mailFileUrl,
	useMailFileText,
	useMailFileUrls,
} from "./use-mail-files";

const TextEditor = lazy(() =>
	import("../../ui/text-editor").then((module) => ({
		default: module.TextEditor,
	})),
);

const LINK = /\bhttps?:\/\/[^\s<>"']+[^\s<>"'.,;:!?)\]]/g;

/** Whether the reader shows the mail's own HTML rather than its text. */
export function showsHtml(mail: MailView): boolean {
	return (
		mail.direction === "in" && Boolean(mail.htmlFile) && mailHtmlSupported()
	);
}

function Linked({ text }: Readonly<{ text: string }>) {
	const parts = useMemo(() => {
		const found: { text: string; href?: string }[] = [];
		let last = 0;
		for (const match of text.matchAll(LINK)) {
			const start = match.index ?? 0;
			if (start > last) found.push({ text: text.slice(last, start) });
			found.push({ text: match[0], href: match[0] });
			last = start + match[0].length;
		}
		if (last < text.length) found.push({ text: text.slice(last) });
		return found;
	}, [text]);
	return parts.map((part, index) =>
		part.href ? (
			<a
				// biome-ignore lint/suspicious/noArrayIndexKey: the parts of one fixed text
				key={index}
				href={part.href}
				target="_blank"
				rel="noopener noreferrer"
				className="break-all text-primary underline-offset-2 hover:underline"
			>
				{part.text}
			</a>
		) : (
			// biome-ignore lint/suspicious/noArrayIndexKey: the parts of one fixed text
			<Fragment key={index}>{part.text}</Fragment>
		),
	);
}

/** Plain text with live links; the mail it replies to folds away under "…". */
function MailText({
	text,
	file,
}: Readonly<{ text: string; file?: IBotMailFile }>) {
	const { t } = useTranslation("bots");
	const [whole, setWhole] = useState(false);
	const [quoteShown, setQuoteShown] = useState(false);
	const full = useMailFileText(file, whole);
	const shown = whole && full.data !== undefined ? full.data : text;
	const { body, quoted } = useMemo(() => splitQuoted(shown), [shown]);
	const quoteLabel = quoteShown
		? t("panel.mail.hideQuoted", "Hide the quoted mail")
		: t("panel.mail.showQuoted", "Show the quoted mail");
	return (
		<div className="flex flex-col items-start gap-2">
			<p className="w-full text-[0.9375rem] leading-relaxed whitespace-pre-wrap wrap-break-word">
				<Linked text={body} />
			</p>
			{quoted && (
				<Button
					type="button"
					variant="secondary"
					size="sm"
					className="h-6 rounded-full px-2"
					aria-expanded={quoteShown}
					aria-label={quoteLabel}
					title={quoteLabel}
					onClick={() => setQuoteShown((open) => !open)}
				>
					<EllipsisIcon aria-hidden />
				</Button>
			)}
			{quoted && quoteShown && (
				<p className="w-full border-l-2 pl-3 text-sm leading-relaxed whitespace-pre-wrap wrap-break-word text-muted-foreground">
					<Linked text={quoted} />
				</p>
			)}
			{file && !whole && (
				<Button
					type="button"
					variant="link"
					className="h-auto p-0"
					onClick={() => setWhole(true)}
				>
					{t("panel.mail.showWhole", "Show the whole message")}
				</Button>
			)}
			{whole && full.isFetching && <Skeleton className="h-4 w-40" />}
			{whole && full.isError && (
				<p className="text-sm text-destructive">
					{t(
						"panel.mail.wholeFailed",
						"Couldn't load the rest of the message.",
					)}
				</p>
			)}
		</div>
	);
}

/**
 * The mail's document, as tall as its content says. The frame has its own origin, so it tells
 * its height and the links clicked in it, and the reader opens those outside the app.
 */
export function MailFrame({
	html,
	title,
}: Readonly<{ html: string; title: string }>) {
	const frame = useRef<HTMLIFrameElement>(null);
	const [height, setHeight] = useState(120);
	useEffect(() => {
		const onMessage = (event: MessageEvent) => {
			if (!frame.current || event.source !== frame.current.contentWindow)
				return;
			const message = readMailFrameMessage(event.data);
			if (!message) return;
			if ("height" in message) setHeight(message.height);
			else void openExternalUrl(message.open);
		};
		window.addEventListener("message", onMessage);
		askMailFrame(frame.current?.contentWindow);
		return () => window.removeEventListener("message", onMessage);
	}, []);
	return (
		<iframe
			ref={frame}
			title={title}
			sandbox={MAIL_FRAME_SANDBOX}
			srcDoc={html}
			onLoad={() => askMailFrame(frame.current?.contentWindow)}
			className="block w-full rounded-lg border bg-white"
			style={{ height }}
		/>
	);
}

function MailHtml({
	mail,
	title,
	fallback,
}: Readonly<{ mail: MailView; title: string; fallback: ReactNode }>) {
	const { t } = useTranslation("bots");
	const [remote, setRemote] = useState(false);
	const source = useMailFileText(mail.htmlFile);
	const inlineFiles = useMemo(
		() =>
			mail.attachments.flatMap((attachment) =>
				attachment.contentId && attachment.file ? [attachment] : [],
			),
		[mail.attachments],
	);
	const signed = useMailFileUrls(
		useMemo(
			() => inlineFiles.flatMap((attachment) => attachment.file ?? []),
			[inlineFiles],
		),
	);
	const document = useMemo(() => {
		if (source.data === undefined) return undefined;
		const inline = new Map<string, string>();
		for (const attachment of inlineFiles) {
			const url = attachment.file && mailFileUrl(signed.data, attachment.file);
			if (url && attachment.contentId)
				inline.set(normalizeContentId(attachment.contentId), url);
		}
		return mailHtmlDocument(source.data, { inline, remote });
	}, [source.data, inlineFiles, signed.data, remote]);
	if (source.isError || document === null) return fallback;
	if (!document || (inlineFiles.length > 0 && signed.isPending)) {
		return <Skeleton className="h-40 w-full rounded-lg" />;
	}
	return (
		<div className="flex flex-col gap-2">
			{document.blockedRemote && (
				<div className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg bg-muted px-3 py-2 text-[0.8125rem] text-muted-foreground">
					<ImageOffIcon className="size-4 shrink-0" aria-hidden />
					<span className="min-w-0 flex-1">
						{t(
							"panel.mail.remoteHidden",
							"Pictures from the web are hidden, so the sender can't tell you opened this mail.",
						)}
					</span>
					<Button
						type="button"
						variant="link"
						size="sm"
						className="h-auto p-0"
						onClick={() => setRemote(true)}
					>
						{t("panel.mail.showPictures", "Show pictures")}
					</Button>
				</div>
			)}
			<MailFrame html={document.html} title={title} />
		</div>
	);
}

function MailMarkdown({ text }: Readonly<{ text: string }>) {
	return (
		<Suspense fallback={<Skeleton className="h-16 w-full" />}>
			<div data-fl-chat-prose className="min-w-0 text-[0.9375rem]">
				<TextEditor
					presentation="chat"
					initialContent={text}
					isMarkdown
					editable={false}
				/>
			</div>
		</Suspense>
	);
}

/**
 * A mail's content: a received mail's own HTML where it has one, else its text with the quoted
 * mail folded away; a bot's own mail as the Markdown it wrote.
 */
export function MailBody({
	mail,
	title,
}: Readonly<{ mail: MailView; title: string }>) {
	if (mail.direction === "out") return <MailMarkdown text={mail.text} />;
	const text = <MailText text={mail.text} file={mail.textFile} />;
	if (!showsHtml(mail)) return text;
	return <MailHtml mail={mail} title={title} fallback={text} />;
}
