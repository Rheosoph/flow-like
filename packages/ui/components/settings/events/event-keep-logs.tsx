"use client";

import { useTranslation } from "@flow-like/locales";
import { Label, Switch } from "../../ui";

export function EventKeepLogs({
	checked,
	canWrite,
	onChange,
}: Readonly<{
	checked: boolean;
	canWrite: boolean;
	onChange: (keep: boolean) => void;
}>) {
	const { t } = useTranslation("settings");
	return (
		<div
			className="flex shrink-0 items-center gap-2"
			title={t(
				"keepFullLogsHint",
				"Runs started by schedules, webhooks and other triggers store their full log only when they warn or fail. Turn this on to store every log.",
			)}
		>
			<Label
				htmlFor="event-keep-full-logs"
				className="text-xs text-muted-foreground"
			>
				{t("keepFullLogs", "Keep full logs for automatic runs")}
			</Label>
			<Switch
				id="event-keep-full-logs"
				checked={checked}
				disabled={!canWrite}
				onCheckedChange={onChange}
			/>
		</div>
	);
}
