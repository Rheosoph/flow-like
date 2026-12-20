"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ChevronDownIcon,
	Loader2Icon,
	PlayCircleIcon,
	ZapIcon,
} from "lucide-react";
import type { IEvent } from "../../../lib/schema/flow/event";
import { Button } from "../../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuTrigger,
} from "../../ui/dropdown-menu";

/** The app's active quick actions, one click from any config page. Absent when there are none. */
export function QuickActionsMenu({
	events,
	isRunning,
	onRun,
}: Readonly<{
	events: readonly IEvent[];
	isRunning: (eventId: string) => boolean;
	onRun: (event: IEvent) => void;
}>) {
	const { t } = useTranslation("settings");
	const actions = events.filter(
		(event) => event.event_type === "quick_action" && event.active,
	);
	if (actions.length === 0) return null;
	const running = actions.some((event) => isRunning(event.id));
	return (
		<DropdownMenu>
			<DropdownMenuTrigger asChild>
				<Button variant="ghost" size="sm" className="h-8 gap-1.5 px-2.5">
					{running ? (
						<Loader2Icon aria-hidden className="size-4 animate-spin" />
					) : (
						<ZapIcon aria-hidden className="size-4 text-primary" />
					)}
					{t("common:quickActions", "Quick Actions")}
					<ChevronDownIcon aria-hidden className="size-3.5 opacity-70" />
				</Button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align="end" className="w-72">
				<DropdownMenuLabel className="text-xs text-muted-foreground">
					{t("configShell.quickActionsHint", "Runs the flow behind the action")}
				</DropdownMenuLabel>
				{actions.map((event) => {
					const busy = isRunning(event.id);
					return (
						<DropdownMenuItem
							key={event.id}
							disabled={busy}
							onSelect={() => onRun(event)}
							className="items-start gap-2.5 py-2"
						>
							{busy ? (
								<Loader2Icon
									aria-hidden
									className="mt-0.5 size-4 animate-spin"
								/>
							) : (
								<PlayCircleIcon
									aria-hidden
									className="mt-0.5 size-4 text-emerald-600 dark:text-emerald-400"
								/>
							)}
							<span className="flex min-w-0 flex-col gap-0.5">
								<span className="truncate text-sm font-medium">
									{event.name}
								</span>
								{event.description && (
									<span className="line-clamp-2 text-xs text-muted-foreground">
										{event.description}
									</span>
								)}
							</span>
						</DropdownMenuItem>
					);
				})}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}
