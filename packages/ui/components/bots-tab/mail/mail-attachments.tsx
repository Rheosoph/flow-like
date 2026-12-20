"use client";

import { useTranslation } from "@flow-like/locales";
import {
	DownloadIcon,
	FileArchiveIcon,
	FileAudioIcon,
	FileCodeIcon,
	FileIcon,
	FileKeyIcon,
	FileSpreadsheetIcon,
	FileTextIcon,
	FileVideoIcon,
	type LucideIcon,
} from "lucide-react";
import Link from "next/link";
import { useMemo } from "react";
import { toast } from "sonner";
import { getErrorMessage } from "../../../lib/error-message";
import { openExternalUrl } from "../../../lib/open-external";
import { humanFileSize } from "../../../lib/utils";
import { useBackend } from "../../../state/backend-state";
import type { IBotMailFile } from "../../../state/backend-state/bot-state";
import { Button } from "../../ui/button";
import type { MailAttachmentView } from "./mail-model";
import { mailFileUrl, useMailFileUrls } from "./use-mail-files";

const KINDS: readonly (readonly [RegExp, LucideIcon])[] = [
	[/^audio\//, FileAudioIcon],
	[/^video\//, FileVideoIcon],
	[/pgp|pkcs|x509|keys?$|signature/, FileKeyIcon],
	[/zip|compressed|tar|rar|7z|gzip/, FileArchiveIcon],
	[/sheet|excel|csv/, FileSpreadsheetIcon],
	[/json|xml|javascript|html|x-sh|yaml/, FileCodeIcon],
	[/pdf|word|document|text|rtf|presentation|powerpoint/, FileTextIcon],
];

function kindIcon(contentType: string): LucideIcon {
	return KINDS.find(([pattern]) => pattern.test(contentType))?.[1] ?? FileIcon;
}

function isImage(attachment: MailAttachmentView): boolean {
	return attachment.contentType.startsWith("image/");
}

/** "PDF", "PNG": the file's extension says its kind in every language. */
function extension(name: string): string | undefined {
	const dot = name.lastIndexOf(".");
	return dot > 0 && dot < name.length - 1
		? name.slice(dot + 1).toUpperCase()
		: undefined;
}

function filesRoute(file: IBotMailFile): string {
	const folder = file.path.split("/").slice(0, -1).join("/");
	return `/library/config/storage?${new URLSearchParams({ id: file.app_id, path: folder })}`;
}

function useDownload() {
	const storage = useBackend().storageState;
	const { t } = useTranslation("bots");
	return async (file: IBotMailFile) => {
		try {
			const [signed] = await storage.downloadStorageItems(file.app_id, [
				file.path,
			]);
			if (!signed?.url) throw new Error(signed?.error ?? file.path);
			await openExternalUrl(signed.url);
		} catch (error) {
			toast.error(
				t("panel.mail.downloadFailed", "Couldn't download the file"),
				{
					description: getErrorMessage(error),
				},
			);
		}
	};
}

function Tile({
	attachment,
	thumbnail,
	onDownload,
}: Readonly<{
	attachment: MailAttachmentView;
	thumbnail?: string;
	onDownload: (file: IBotMailFile) => void;
}>) {
	const { t } = useTranslation("bots");
	const Icon = kindIcon(attachment.contentType);
	const kind = extension(attachment.name);
	const meta = attachment.skipped
		? t("crew.note.mail.notKept", "not kept: {{reason}}", {
				reason: attachment.skipped,
			})
		: [kind, attachment.size !== undefined && humanFileSize(attachment.size)]
				.filter(Boolean)
				.join(" · ");
	const { file } = attachment;
	return (
		<li
			data-slot="mail-attachment"
			className="relative flex min-w-0 items-center gap-3 rounded-xl border bg-card p-2 pr-1.5 transition-colors has-[a:hover]:bg-muted/50"
		>
			<span className="grid size-10 shrink-0 place-items-center overflow-hidden rounded-lg bg-muted text-muted-foreground">
				{thumbnail ? (
					<img src={thumbnail} alt="" className="size-full object-cover" />
				) : (
					<Icon className="size-5" aria-hidden />
				)}
			</span>
			<span className="flex min-w-0 flex-1 flex-col">
				{file ? (
					<Link
						href={filesRoute(file)}
						className="truncate text-sm font-medium outline-none after:absolute after:inset-0 after:rounded-xl focus-visible:after:ring-2 focus-visible:after:ring-ring"
						title={t("panel.mail.openInFiles", "Open {{name}} in Files", {
							name: attachment.name,
						})}
					>
						{attachment.name}
					</Link>
				) : (
					<span className="truncate text-sm font-medium text-muted-foreground">
						{attachment.name}
					</span>
				)}
				{meta && (
					<span className="truncate text-xs text-muted-foreground">{meta}</span>
				)}
			</span>
			{file && (
				<Button
					type="button"
					variant="ghost"
					size="icon"
					className="relative z-10 size-8 shrink-0 text-muted-foreground"
					aria-label={t("panel.mail.download", "Download {{name}}", {
						name: attachment.name,
					})}
					title={t("panel.mail.download", "Download {{name}}", {
						name: attachment.name,
					})}
					onClick={() => onDownload(file)}
				>
					<DownloadIcon aria-hidden />
				</Button>
			)}
		</li>
	);
}

/** The mail's files: pictures as small previews, every file opens in Files or downloads. */
export function MailAttachmentList({
	attachments,
}: Readonly<{ attachments: readonly MailAttachmentView[] }>) {
	const { t } = useTranslation("bots");
	const download = useDownload();
	const images = useMemo(
		() =>
			attachments.flatMap((attachment) =>
				isImage(attachment) && attachment.file ? [attachment.file] : [],
			),
		[attachments],
	);
	const signed = useMailFileUrls(images);
	if (attachments.length === 0) return null;
	return (
		<section className="flex flex-col gap-2">
			<h4 className="text-[0.8125rem] font-medium text-muted-foreground">
				{t("crew.note.mail.attachments", "Attachments")}{" "}
				<span className="tabular-nums">{attachments.length}</span>
			</h4>
			<ul className="grid gap-2 @md:grid-cols-2">
				{attachments.map((attachment, index) => (
					<Tile
						key={`${attachment.name}-${attachment.file?.sha256 ?? index}`}
						attachment={attachment}
						thumbnail={
							isImage(attachment) && attachment.file
								? mailFileUrl(signed.data, attachment.file)
								: undefined
						}
						onDownload={(file) => void download(file)}
					/>
				))}
			</ul>
		</section>
	);
}
