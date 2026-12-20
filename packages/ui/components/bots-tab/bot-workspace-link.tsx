"use client";

import { useTranslation } from "@flow-like/locales";
import { useRouter } from "next/navigation";
import { useCallback } from "react";
import { toast } from "sonner";
import type { IBot } from "../../state/backend-state/bot-state";
import { workspaceFullViewRoute } from "./bot-workspace-panes";
import {
	type WorkspaceFailure,
	useBotWorkspace,
	workspaceFailure,
} from "./use-bot-workspace";

/** Where the bot's workspace app opens, once it is set up, and how to set it up and go there. */
export interface BotWorkspaceEntry {
	/** Whether this host can offer a workspace for the bot. */
	shown: boolean;
	href?: string;
	busy: boolean;
	open: () => Promise<void>;
}

/**
 * The way into the bot's workspace app. Reading it never sets a workspace up; `open` does, the
 * same as opening Files or Data.
 */
export function useBotWorkspaceEntry(
	bot: IBot,
	name: string,
): BotWorkspaceEntry {
	const { t } = useTranslation("bots");
	const router = useRouter();
	const { supported, query } = useBotWorkspace(bot.id, false);

	const report = useCallback(
		(failure: WorkspaceFailure) => {
			if (failure.kind === "unsupported") {
				toast.error(
					t(
						"workspace.unsupported",
						"Files and data for {{name}} aren't available here yet.",
						{ name },
					),
				);
				return;
			}
			const title =
				failure.kind === "refused"
					? t(
							"workspace.refused",
							"{{name}} can't keep its own files and data yet.",
							{ name },
						)
					: t("workspace.failed", "Couldn't set up {{name}}'s workspace.", {
							name,
						});
			toast.error(title, { description: failure.message });
		},
		[name, t],
	);

	const open = useCallback(async () => {
		const result = await query.refetch();
		if (result.data) router.push(workspaceFullViewRoute(result.data.app_id));
		else report(workspaceFailure(result.error));
	}, [query, report, router]);

	const appId = query.data?.app_id;
	return {
		shown:
			supported &&
			!(query.isError && workspaceFailure(query.error).kind !== "failed"),
		href: appId ? workspaceFullViewRoute(appId) : undefined,
		busy: query.isFetching,
		open,
	};
}
