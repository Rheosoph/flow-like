"use client";

import { useTranslation } from "@flow-like/locales";
import { GitForkIcon } from "lucide-react";
import Link from "next/link";
import { formatAbsoluteDateTime, formatRelativeTime } from "../../../lib/date";
import type { IApp } from "../../../types";
import { Card, CardContent, CardHeader, CardTitle } from "../../ui/card";
import { Skeleton } from "../../ui/skeleton";
import { UpstreamDialog } from "./upstream-dialog";
import { useForkOrigin } from "./use-fork-origin";

export interface ForkLineageCardProps {
	localApp: IApp;
	canEdit: boolean;
}

function ForkOrigin({ sourceId }: Readonly<{ sourceId: string }>) {
	const { t } = useTranslation("settings");
	const { origin, loading } = useForkOrigin(sourceId);

	if (loading) return <Skeleton className="h-5 w-40" />;
	if (origin)
		return (
			<Link
				href={origin.href}
				className="font-medium text-foreground underline-offset-4 hover:underline"
			>
				{origin.name}
			</Link>
		);
	return (
		<div className="space-y-1">
			<p className="text-muted-foreground">
				{t(
					"theOriginalIsNoLongerAvailableToYou",
					"The original is no longer available to you.",
				)}
			</p>
			<code className="block truncate font-mono text-xs text-muted-foreground">
				{sourceId}
			</code>
		</div>
	);
}

export function ForkLineageCard({
	localApp,
	canEdit,
}: Readonly<ForkLineageCardProps>) {
	const { t, i18n } = useTranslation("settings");
	const sourceId = localApp.forked_from;
	if (!sourceId) return null;

	const forkedAt = localApp.forked_at;
	const when = formatRelativeTime(forkedAt, "long", "", {
		locale: i18n.language,
	});

	return (
		<Card className="gap-3">
			<CardHeader>
				<CardTitle className="flex items-center gap-2 text-base">
					<GitForkIcon className="h-4 w-4" />
					{t("forkedFrom", "Forked from")}
				</CardTitle>
			</CardHeader>
			<CardContent className="flex flex-wrap items-center justify-between gap-3 text-sm">
				<div className="min-w-0 space-y-1 wrap-anywhere">
					<ForkOrigin sourceId={sourceId} />
					{when && (
						<p
							className="text-xs text-muted-foreground"
							title={formatAbsoluteDateTime(forkedAt)}
						>
							{t("forkedWhen", "Forked {{when}}", { when })}
						</p>
					)}
				</div>
				{canEdit && !localApp.bot_id && (
					<UpstreamDialog
						key={`${localApp.id}:${sourceId}`}
						appId={localApp.id}
						sourceId={sourceId}
					/>
				)}
			</CardContent>
		</Card>
	);
}
