"use client";

import { useTranslation } from "@flow-like/locales";
import {
	AlertTriangleIcon,
	DownloadIcon,
	EyeIcon,
	Loader2Icon,
	RotateCcwIcon,
	WifiOffIcon,
} from "lucide-react";
import type { ReactNode } from "react";
import { humanFileSize } from "../../lib/utils";
import { Button } from "../ui/button";
import { Progress } from "../ui/progress";
import type {
	EditorRuntimeErrorCode,
	EditorRuntimeState,
} from "./editor-runtime";

// Pages size their content by min-height only, where `h-full` falls back to the
// iframe's 150px default. Flex layout sizes this area instead, and the basis is
// its height wherever the parent's height is not definite.
export function EditorFrameArea({ children }: { children: ReactNode }) {
	return (
		<div className="relative min-h-0 flex-[1_1_max(24rem,calc(100dvh_-_8rem))]">
			<div className="absolute inset-0">{children}</div>
		</div>
	);
}

export function EditorLoading({
	label,
	runtime,
}: {
	label: string;
	runtime: EditorRuntimeState;
}) {
	const { t } = useTranslation("common");
	if (runtime.phase === "download" && runtime.cached < runtime.total) {
		const percent = runtime.total
			? Math.round((runtime.loaded / runtime.total) * 100)
			: 0;
		const title = t("editorRuntime.downloading", "Downloading {{label}}", {
			label,
		});
		return (
			<span className="flex w-full max-w-xs flex-col items-center gap-2 px-4 text-center">
				<span className="flex items-center gap-2">
					<Loader2Icon className="size-4 animate-spin" />
					{title}
				</span>
				<Progress value={percent} className="h-1.5" aria-label={title} />
				<span className="text-xs text-muted-foreground tabular-nums">
					{t("editorRuntime.downloadProgress", "{{loaded}} of {{total}}", {
						loaded: humanFileSize(runtime.loaded, true),
						total: humanFileSize(runtime.total, true),
					})}
				</span>
			</span>
		);
	}
	return (
		<>
			<Loader2Icon className="size-4 animate-spin" />
			{runtime.phase === "start"
				? t("editorRuntime.starting", "Starting {{label}}...", { label })
				: t("editorRuntime.loading", "Loading {{label}}...", { label })}
		</>
	);
}

function useFailureCopy(
	label: string,
	code: EditorRuntimeErrorCode | undefined,
	error: string,
) {
	const { t } = useTranslation("common");
	switch (code) {
		case "offline":
			return {
				title: t("editorRuntime.offlineTitle", "You're offline"),
				detail: t(
					"editorRuntime.offlineDetail",
					"{{label}} is downloaded the first time you open it. Connect to the internet and try again.",
					{ label },
				),
			};
		case "network":
			return {
				title: t(
					"editorRuntime.networkTitle",
					"{{label}} couldn't be downloaded",
					{ label },
				),
				detail: t(
					"editorRuntime.networkDetail",
					"Check your internet connection and try again.",
				),
			};
		case "unavailable":
			return {
				title: t(
					"editorRuntime.unavailableTitle",
					"{{label}} is unavailable right now",
					{ label },
				),
				detail: t(
					"editorRuntime.unavailableDetail",
					"The editor download service didn't respond. Try again in a few minutes.",
				),
			};
		case "integrity":
			return {
				title: t(
					"editorRuntime.integrityTitle",
					"The {{label}} download was damaged",
					{ label },
				),
				detail: t(
					"editorRuntime.integrityDetail",
					"The downloaded files didn't match the published editor. Try again. If it keeps failing, a proxy or firewall may be changing downloads.",
				),
			};
		case "unsupported":
			return {
				title: t(
					"editorRuntime.unsupportedTitle",
					"This browser can't run {{label}}",
					{ label },
				),
				detail: t(
					"editorRuntime.unsupportedDetail",
					"Update your browser or use the Flow-Like desktop app.",
				),
			};
		default:
			return {
				title: t(
					"editorRuntime.openFailedTitle",
					"The file couldn't be opened",
				),
				detail: error,
			};
	}
}

export function EditorLoadFailure({
	label,
	runtime,
	error,
	onRetry,
	onPreview,
	downloadUrl,
	downloadName,
}: {
	label: string;
	runtime: EditorRuntimeState;
	error: string;
	onRetry: () => void;
	onPreview?: () => void;
	downloadUrl?: string;
	downloadName?: string;
}) {
	const { t } = useTranslation("common");
	const code = runtime.phase === "failed" ? runtime.code : undefined;
	const copy = useFailureCopy(label, code, error);
	const Icon = code === "offline" ? WifiOffIcon : AlertTriangleIcon;
	return (
		<div className="flex h-full items-center justify-center overflow-auto p-6">
			<div
				role="alert"
				className="flex max-w-md flex-col items-center gap-3 text-center"
			>
				<Icon className="size-6 text-muted-foreground" />
				<p className="text-sm font-medium">{copy.title}</p>
				{copy.detail && (
					<p className="text-sm text-muted-foreground">{copy.detail}</p>
				)}
				<div className="flex flex-wrap justify-center gap-2">
					<Button variant="outline" size="sm" onClick={onRetry}>
						<RotateCcwIcon /> {t("editorRuntime.retry", "Try again")}
					</Button>
					{onPreview && (
						<Button variant="outline" size="sm" onClick={onPreview}>
							<EyeIcon /> {t("editorRuntime.showPreview", "Show preview")}
						</Button>
					)}
					{downloadUrl && (
						<Button asChild variant="ghost" size="sm">
							<a
								href={downloadUrl}
								download={downloadName}
								target="_blank"
								rel="noopener noreferrer"
							>
								<DownloadIcon />{" "}
								{t("editorRuntime.downloadFile", "Download file")}
							</a>
						</Button>
					)}
				</div>
			</div>
		</div>
	);
}
