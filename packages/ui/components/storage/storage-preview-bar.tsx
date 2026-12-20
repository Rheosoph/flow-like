"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ChevronLeftIcon,
	DownloadIcon,
	MaximizeIcon,
	MinimizeIcon,
	XIcon,
} from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "../ui/button";

function IconAction({
	label,
	onClick,
	children,
}: Readonly<{ label: string; onClick: () => void; children: ReactNode }>) {
	return (
		<Button
			variant="ghost"
			size="icon"
			className="size-8 rounded-full"
			aria-label={label}
			title={label}
			onClick={onClick}
		>
			{children}
		</Button>
	);
}

/**
 * The bar above an open file. With `onBack` it is the top of a full layer
 * ("‹ folder" over the file's name); without it, a slim header beside the list.
 */
export function StoragePreviewBar({
	name,
	backLabel,
	onBack,
	actions,
	onDownload,
	onMaximize,
	onMinimize,
	onClose,
}: Readonly<{
	name: string;
	backLabel?: string;
	onBack?: () => void;
	/** Extra controls before the built-in ones, such as Edit. */
	actions?: ReactNode;
	onDownload?: () => void;
	onMaximize?: () => void;
	onMinimize?: () => void;
	onClose?: () => void;
}>) {
	const { t } = useTranslation("common");
	const controls = (
		<div className="flex shrink-0 items-center gap-1">
			{actions}
			{onDownload && (
				<IconAction
					label={t("storageBrowser.download", "Download")}
					onClick={onDownload}
				>
					<DownloadIcon className="size-4" aria-hidden />
				</IconAction>
			)}
			{onMaximize && (
				<IconAction
					label={t("storageBrowser.maximizePreview", "Open larger")}
					onClick={onMaximize}
				>
					<MaximizeIcon className="size-4" aria-hidden />
				</IconAction>
			)}
			{onMinimize && (
				<IconAction
					label={t("storageBrowser.minimizePreview", "Show beside the list")}
					onClick={onMinimize}
				>
					<MinimizeIcon className="size-4" aria-hidden />
				</IconAction>
			)}
			{onClose && (
				<IconAction
					label={t("storageBrowser.closePreview", "Close preview")}
					onClick={onClose}
				>
					<XIcon className="size-4" aria-hidden />
				</IconAction>
			)}
		</div>
	);

	if (onBack) {
		return (
			<div className="flex shrink-0 flex-col gap-0.5 border-b px-2 pt-2 pb-2">
				<Button
					variant="ghost"
					size="sm"
					className="h-8 max-w-full justify-start gap-0.5 self-start px-1.5 text-primary hover:text-primary"
					onClick={onBack}
				>
					<ChevronLeftIcon className="size-4 shrink-0" aria-hidden />
					<span className="truncate">{backLabel}</span>
				</Button>
				<div className="flex min-w-0 items-center gap-2 pl-2">
					<h3 className="min-w-0 flex-1 truncate text-lg font-semibold">
						{name}
					</h3>
					{controls}
				</div>
			</div>
		);
	}

	return (
		<div className="flex min-h-11 shrink-0 items-center gap-2 border-b px-3 py-1">
			<h3 className="min-w-0 flex-1 truncate text-sm font-semibold">{name}</h3>
			{controls}
		</div>
	);
}
