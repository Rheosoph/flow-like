"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowUpRightIcon, ChevronRightIcon, GitForkIcon } from "lucide-react";
import Link from "next/link";
import { CONFIG_ROUTES, configHref } from "../../../lib/config-nav";
import { type IApp, IAppVisibility } from "../../../lib/schema/app/app";
import { Button } from "../../ui/button";
import { Skeleton } from "../../ui/skeleton";
import { useForkOrigin } from "./use-fork-origin";

function SourceName({
	sourceId,
	onNavigate,
}: Readonly<{ sourceId: string; onNavigate?: () => void }>) {
	const { origin, loading } = useForkOrigin(sourceId);
	if (loading) return <Skeleton className="h-5 w-28 max-w-full" />;
	if (!origin)
		return (
			<code className="block truncate text-xs" title={sourceId}>
				{sourceId}
			</code>
		);
	return (
		<Link
			href={origin.href}
			onNavigate={onNavigate}
			title={origin.name}
			className="flex items-center gap-1 text-sm font-semibold underline-offset-4 hover:underline"
		>
			<span className="truncate">{origin.name}</span>
			<ArrowUpRightIcon
				className="size-3.5 shrink-0 text-muted-foreground"
				aria-hidden
			/>
		</Link>
	);
}

export function ForkNavBlock({
	app,
	canEdit,
	onNavigate,
}: Readonly<{
	app?: Pick<IApp, "id" | "forked_from" | "visibility" | "bot_id">;
	canEdit: boolean;
	onNavigate?: () => void;
}>) {
	const { t } = useTranslation("settings");
	if (!app?.forked_from) return null;
	const canUpdate =
		!app.bot_id && (app.visibility === IAppVisibility.Offline || canEdit);

	return (
		<section
			aria-label={t("forkedFrom", "Forked from")}
			className="mb-2 flex min-w-0 flex-col gap-3 rounded-lg border bg-muted/30 p-3 md:mt-3 md:mb-1"
		>
			<div className="flex min-w-0 items-center gap-2.5">
				<span className="grid size-9 shrink-0 place-items-center rounded-lg bg-primary/10 text-primary">
					<GitForkIcon className="size-5" aria-hidden />
				</span>
				<div className="min-w-0 flex-1">
					<p className="text-xs text-muted-foreground">
						{t("forkedFrom", "Forked from")}
					</p>
					<SourceName sourceId={app.forked_from} onNavigate={onNavigate} />
				</div>
			</div>
			<Button
				asChild
				variant="outline"
				size="sm"
				className="h-auto min-h-10 justify-between text-left whitespace-normal md:min-h-8"
			>
				<Link
					href={configHref(
						CONFIG_ROUTES.settings,
						encodeURIComponent(app.id),
						"sharing",
					)}
					onNavigate={onNavigate}
				>
					{canUpdate
						? t("upstream.title", "Upstream changes")
						: t("sharing", "Sharing")}
					<ChevronRightIcon className="size-3.5" aria-hidden />
				</Link>
			</Button>
		</section>
	);
}
