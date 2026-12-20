"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
import { cn } from "../../../lib/utils";
import { AppTypeMark } from "../../ui/app-type-mark";
import { Skeleton } from "../../ui/skeleton";
import { useStartAppCards } from "./start-app-cards";

const SKELETONS = ["first", "second", "third"] as const;
const CHIP = "h-10 min-w-0 max-w-44 flex-1 basis-0 rounded-full";

/** Up to three of the person's apps over a phone's composer, sharing the row's width. */
export function LaunchpadAppChips({
	className,
}: Readonly<{ className?: string }>) {
	const { t } = useTranslation("chat");
	const { cards, loading } = useStartAppCards();
	if (!loading && cards.length === 0) return null;
	return (
		<nav
			aria-label={t("start.apps.heading", "Your apps")}
			className={cn("flex justify-center gap-2 px-3 pb-2", className)}
		>
			{loading
				? SKELETONS.map((key) => <Skeleton key={key} className={CHIP} />)
				: cards.map(({ app, metadata }) => {
						const name = metadata?.name ?? app.id;
						return (
							<Link
								key={app.id}
								href={`/use?id=${encodeURIComponent(app.id)}`}
								className={cn(
									CHIP,
									"flex items-center gap-2 bg-muted/60 pr-3.5 pl-1.5 text-sm font-medium text-foreground outline-none transition-colors hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring",
								)}
							>
								<AppTypeMark
									type={app.app_type}
									size={28}
									src={metadata?.icon ?? undefined}
									fallback={name.slice(0, 2).toUpperCase()}
									hideBadge
								/>
								<span className="truncate">{name}</span>
							</Link>
						);
					})}
		</nav>
	);
}
