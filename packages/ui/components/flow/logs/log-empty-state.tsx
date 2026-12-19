import { useTranslation } from "@flow-like/locales";
import { ScrollIcon } from "lucide-react";
import { memo } from "react";

function EmptyMessage({
	title,
	detail,
	action,
	onAction,
}: Readonly<{
	title: string;
	detail?: string;
	action?: string;
	onAction?: () => void;
}>) {
	return (
		<div className="flex h-full flex-col items-center justify-center gap-1 px-6 text-center">
			<ScrollIcon aria-hidden className="size-5 text-muted-foreground/60" />
			<p className="text-sm font-medium">{title}</p>
			{detail ? (
				<p className="max-w-md text-xs text-muted-foreground wrap-anywhere">
					{detail}
				</p>
			) : null}
			{action && onAction ? (
				<button
					type="button"
					onClick={onAction}
					className="mt-1 rounded-md border px-2 py-0.5 text-xs hover:bg-secondary"
				>
					{action}
				</button>
			) : null}
		</div>
	);
}

/** Why the list is empty: the load failed, the filters hide everything, or the run logged nothing. */
export const LogEmptyState = memo(function LogEmptyState({
	error,
	filtered,
	runFailed = false,
	notKept = 0,
	onRetry,
	onClearFilters,
}: Readonly<{
	error?: Error;
	filtered: boolean;
	/** The run carries a stored failure reason, shown above the list. */
	runFailed?: boolean;
	/** Log rows a quiet run counted but did not store. */
	notKept?: number;
	onRetry: () => void;
	onClearFilters: () => void;
}>) {
	const { t } = useTranslation("flow");
	if (error) {
		return (
			<EmptyMessage
				title={t("logViewLoadError", "Couldn't load the logs")}
				detail={error.message}
				action={t("logViewRetry", "Retry")}
				onAction={onRetry}
			/>
		);
	}
	if (filtered) {
		return (
			<EmptyMessage
				title={t("logViewNoMatches", "No logs match these filters")}
				action={t("logViewClearFilters", "Clear filters")}
				onAction={onClearFilters}
			/>
		);
	}
	if (notKept > 0) {
		return (
			<EmptyMessage
				title={t("logViewNotKept", "Logs were not kept for this run")}
				detail={t(
					"logViewNotKeptHint",
					"It finished without warnings, so its {{rows}} log messages were not stored. Turn on “Keep full logs for automatic runs” in the event settings to keep them.",
					{ rows: notKept },
				)}
			/>
		);
	}
	if (runFailed) {
		return (
			<EmptyMessage
				title={t("logViewNoRunLogs", "This run wrote no logs")}
				detail={t(
					"logViewNoRunLogsHint",
					"It stopped before logging anything. The reason is shown above.",
				)}
			/>
		);
	}
	return (
		<EmptyMessage
			title={t("noLogs", "No Logs")}
			detail={t(
				"noLogsFoundYetStartAnEventToSeeYourResultsHere",
				"No logs found yet, start an event to see your results here!",
			)}
		/>
	);
});
