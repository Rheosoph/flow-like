"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery } from "@tanstack/react-query";
import { ChevronRight } from "lucide-react";
import Link from "next/link";
import { IAppSearchSort } from "../../../lib/schema/app/app-search-query";
import { useBackend } from "../../../state/backend-state";
import { appPairs } from "../../library/library-types";
import { Badge } from "../../ui/badge";
import { useHomeLibrary } from "../home-content/collections";
import { useHomeScope } from "../home-content/shared";

const NEW_FOR_SECONDS = 30 * 24 * 60 * 60;

/** Whether an app created at `createdAt` (seconds) still counts as new at `now` (milliseconds). */
export function isNewApp(createdAt: number | undefined, now: number): boolean {
	if (!createdAt) return false;
	const age = now / 1000 - createdAt;
	return age >= 0 && age <= NEW_FOR_SECONDS;
}

/** The newest app in Explore, shown above the question while it is new and not yet the person's. */
export function NewAppPill() {
	const { t } = useTranslation("chat");
	const backend = useBackend();
	const scope = useHomeScope();
	const library = useHomeLibrary();
	const newest = useQuery({
		queryKey: ["home", ...scope, "start", "newest-app"],
		queryFn: async () => {
			const rows = await backend.appState.searchApps(
				undefined,
				undefined,
				undefined,
				undefined,
				undefined,
				IAppSearchSort.NewestCreated,
				undefined,
				0,
				1,
			);
			return appPairs(rows)[0] ?? null;
		},
		staleTime: 10 * 60_000,
		retry: false,
	});
	const pair = newest.data;
	if (!pair || !library.data) return null;
	const [app, metadata] = pair;
	if (
		!metadata?.name ||
		!isNewApp(app.created_at?.secs_since_epoch, Date.now())
	)
		return null;
	if (appPairs(library.data).some(([owned]) => owned.id === app.id))
		return null;
	return (
		<Link
			href={`/store?id=${encodeURIComponent(app.id)}`}
			className="inline-flex max-w-full items-center gap-2 rounded-full border bg-card py-1 pl-1 pr-3 text-[13px] transition-colors hover:bg-muted/60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
		>
			<Badge className="shrink-0 rounded-full px-2 py-0.5 text-[11px]">
				{t("start.newApp.badge", "New app")}
			</Badge>
			<span className="truncate">
				<span className="font-medium">{metadata.name}</span>
				{metadata.description && (
					<span className="text-muted-foreground">
						{" "}
						· {metadata.description}
					</span>
				)}
			</span>
			<ChevronRight className="size-3.5 shrink-0" aria-hidden />
		</Link>
	);
}
