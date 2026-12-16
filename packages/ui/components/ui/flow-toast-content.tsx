"use client";

import { useTranslation } from "@flow-like/locales";
import {
	CheckIcon,
	CopyIcon,
	DownloadIcon,
	ExternalLinkIcon,
	Loader2Icon,
} from "lucide-react";
import { Fragment, useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { openExternalUrl } from "../../lib/open-external";
import {
	type ParsedToastMessage,
	type ToastFileLink,
	type ToastSegment,
	isLongToastText,
} from "../../lib/toast-message";
import { cn } from "../../lib/utils";
import {
	getAttachmentHost,
	splitFileName,
} from "../interfaces/chat-default/attachment";
import { downloadLinkedFile } from "../storage/save-download";
import { Button } from "./button";
import { FileTypeIcon, fileTypeCategory } from "./file-type-visuals";

const COPIED_FEEDBACK_MS = 1500;

function useCopy() {
	const { t } = useTranslation("common");
	const [copied, setCopied] = useState(false);

	useEffect(() => {
		if (!copied) return;
		const timer = setTimeout(() => setCopied(false), COPIED_FEEDBACK_MS);
		return () => clearTimeout(timer);
	}, [copied]);

	const copy = useCallback(
		(text: string) => {
			navigator.clipboard.writeText(text).then(
				() => setCopied(true),
				(error) => {
					console.warn("Copying the toast text failed:", error);
					toast.error(t("copyFailed", "Could not copy"));
				},
			);
		},
		[t],
	);

	return { copied, copy };
}

const isWebLink = (url: string) => /^https?:/i.test(url);

function ToastLink({
	segment,
}: Readonly<{ segment: ToastSegment & { kind: "link" } }>) {
	return (
		<a
			href={segment.url}
			title={segment.url}
			className="text-primary underline underline-offset-2 hover:no-underline"
			onClick={(event) => {
				event.preventDefault();
				void openExternalUrl(segment.url);
			}}
		>
			{segment.label}
		</a>
	);
}

function ToastText({
	parsed,
	message,
}: Readonly<{ parsed: ParsedToastMessage; message: string }>) {
	const { t } = useTranslation("common");
	const [expanded, setExpanded] = useState(false);
	const { copied, copy } = useCopy();
	const long = isLongToastText(parsed);

	return (
		<div className="flex min-w-0 flex-col gap-1">
			<div
				className={cn(
					"whitespace-pre-wrap [overflow-wrap:anywhere]",
					long && !expanded && "line-clamp-4",
					expanded && "max-h-60 overflow-y-auto pr-1",
				)}
			>
				{parsed.segments.map((segment, index) =>
					segment.kind === "text" ? (
						// biome-ignore lint/suspicious/noArrayIndexKey: segments of one message never reorder.
						<Fragment key={index}>{segment.text}</Fragment>
					) : (
						// biome-ignore lint/suspicious/noArrayIndexKey: segments of one message never reorder.
						<ToastLink key={index} segment={segment} />
					),
				)}
			</div>
			{long && (
				<div className="flex items-center gap-3 text-xs font-normal text-muted-foreground">
					<button
						type="button"
						className="hover:text-foreground"
						onClick={() => setExpanded((value) => !value)}
					>
						{expanded ? t("showLess", "Show less") : t("showMore", "Show more")}
					</button>
					<button
						type="button"
						className="inline-flex items-center gap-1 hover:text-foreground"
						onClick={() => copy(message)}
					>
						{copied ? (
							<CheckIcon className="size-3" />
						) : (
							<CopyIcon className="size-3" />
						)}
						{copied ? t("copied", "Copied!") : t("copy", "Copy")}
					</button>
				</div>
			)}
		</div>
	);
}

function ToastFile({ file }: Readonly<{ file: ToastFileLink }>) {
	const { t } = useTranslation("common");
	const [saving, setSaving] = useState(false);
	const { copied, copy } = useCopy();
	const { stem, suffix } = splitFileName(file.fileName);
	const kind =
		fileTypeCategory(file.fileName) ??
		(suffix ? suffix.slice(1).toUpperCase() : null);
	const meta = [kind, getAttachmentHost(file.url)].filter(Boolean).join(" · ");

	const save = useCallback(async () => {
		setSaving(true);
		try {
			await downloadLinkedFile(file.url, file.fileName);
		} finally {
			setSaving(false);
		}
	}, [file]);

	return (
		<div className="flex w-full min-w-0 flex-col gap-2 rounded-md border bg-background/60 p-2 font-normal text-foreground">
			<div className="flex min-w-0 items-center gap-2.5">
				<div className="flex size-9 shrink-0 items-center justify-center rounded-md bg-muted text-muted-foreground">
					<FileTypeIcon name={file.fileName} className="size-4" />
				</div>
				<div className="min-w-0 flex-1">
					<p className="flex min-w-0 text-sm font-medium" title={file.fileName}>
						<span className="truncate">{stem}</span>
						<span className="shrink-0">{suffix}</span>
					</p>
					{meta && (
						<p className="truncate text-xs text-muted-foreground">{meta}</p>
					)}
				</div>
			</div>
			<div className="flex items-center gap-1.5">
				<Button
					size="sm"
					variant="secondary"
					className="h-7"
					disabled={saving}
					onClick={() => void save()}
				>
					{saving ? <Loader2Icon className="animate-spin" /> : <DownloadIcon />}
					{t("download", "Download")}
				</Button>
				{isWebLink(file.url) && (
					<Button
						size="sm"
						variant="ghost"
						className="h-7"
						onClick={() => void openExternalUrl(file.url)}
					>
						<ExternalLinkIcon />
						{t("open", "Open")}
					</Button>
				)}
				<Button
					size="icon"
					variant="ghost"
					className="ml-auto size-7"
					title={copied ? t("copied", "Copied!") : t("copyLink", "Copy Link")}
					aria-label={t("copyLink", "Copy Link")}
					onClick={() => copy(file.url)}
				>
					{copied ? <CheckIcon /> : <CopyIcon />}
				</Button>
			</div>
		</div>
	);
}

function ToastFiles({ files }: Readonly<{ files: ToastFileLink[] }>) {
	return (
		<div className="mt-1 flex w-full min-w-0 flex-col gap-1.5">
			{files.map((file, index) => (
				// biome-ignore lint/suspicious/noArrayIndexKey: one message may link the same file twice.
				<ToastFile key={index} file={file} />
			))}
		</div>
	);
}

/** Title and description of a toast whose message carries links, files or more text than fits. */
export function richToastParts(parsed: ParsedToastMessage, message: string) {
	const files =
		parsed.files.length > 0 ? <ToastFiles files={parsed.files} /> : undefined;
	if (parsed.segments.length === 0)
		return { title: files, description: undefined };
	return {
		title: <ToastText parsed={parsed} message={message} />,
		description: files,
	};
}
