"use client";

import {
	Shortcuts as ShortcutsUI,
	nowSystemTime,
	useBackend,
	useInvalidateInvoke,
	useInvoke,
} from "@flow-like/flow-like-ui";
import type { PinnedSectionSlot } from "@flow-like/flow-like-ui/components/app-shell/pinned-section";
import { useClientRouter } from "@flow-like/flow-like-ui/lib/client-navigation";
import { useTranslation } from "@flow-like/locales";
import { useLiveQuery } from "dexie-react-hooks";
import { usePathname, useSearchParams } from "next/navigation";
import { useCallback } from "react";
import { toast } from "sonner";
import { appsDB } from "../lib/apps-db";

/** Creates a coding project with its first flow and opens it. */
export function useCreateFlowProject() {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const router = useClientRouter();
	const invalidate = useInvalidateInvoke();
	const currentProfile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);

	return useCallback(
		async (projectName: string, isOnline: boolean) => {
			const meta = {
				name: projectName,
				description: t(
					"codingProjectProjectname",
					"Coding project: {{projectName}}",
					{ projectName },
				),
				tags: ["coding", "development"],
				use_case: "Development",
				created_at: nowSystemTime(),
				updated_at: nowSystemTime(),
				preview_media: [],
			};

			const app = await backend.appState.createApp(meta, [], isOnline);

			if (currentProfile.data) {
				await backend.userState.updateProfileApp(
					currentProfile.data,
					{
						app_id: app.id,
						favorite: false,
						pinned: false,
					},
					"Upsert",
				);
			}

			const boards = await backend.boardState.getBoardSummaries(app.id);
			const firstBoard = boards?.[0];

			if (firstBoard) {
				router.push(`/flow?id=${firstBoard.id}&app=${app.id}`);
			} else {
				router.push(`/library/config?id=${app.id}`);
			}

			await invalidate(backend.appState.getApps, []);
		},
		[
			currentProfile.data,
			backend.appState,
			backend.userState,
			backend.boardState,
			invalidate,
			router,
			t,
		],
	);
}

/** The page shortcuts of the current profile, after whatever the Pinned slot puts first. */
export function Shortcuts(slot: Readonly<Partial<PinnedSectionSlot>>) {
	const backend = useBackend();
	const router = useClientRouter();
	const pathname = usePathname();
	const searchParams = useSearchParams();
	const currentProfile = useInvoke(
		backend.userState.getSettingsProfile,
		backend.userState,
		[],
	);

	const shortcuts = useLiveQuery(async () => {
		if (!currentProfile.data?.hub_profile.id) return [];
		return await appsDB.shortcuts
			.where("profileId")
			.equals(currentProfile.data.hub_profile.id)
			.sortBy("order");
	}, [currentProfile.data?.hub_profile.id]);

	const appMetadata = useInvoke(backend.appState.getApps, backend.appState, []);

	return (
		<ShortcutsUI
			{...slot}
			db={appsDB}
			shortcuts={shortcuts}
			currentProfileId={currentProfile.data?.hub_profile.id}
			pathname={pathname}
			search={searchParams.toString()}
			onNavigate={(path: string) => router.push(path)}
			backend={backend}
			appMetadata={appMetadata.data}
			getAppMetadataById={(appId, metadata) => {
				const meta = metadata.find(([app]) => app.id === appId)?.[1];
				return meta ? { name: meta.name, icon: meta.icon ?? undefined } : null;
			}}
			getBoardsByAppId={(backend, appId) =>
				backend.boardState.getBoardSummaries(appId)
			}
			toast={toast}
			onShortcutsChanged={async (_profileId, nextShortcuts) => {
				if (!currentProfile.data) return;
				await backend.userState.updateProfileShortcuts(
					currentProfile.data,
					nextShortcuts,
				);
			}}
		/>
	);
}
