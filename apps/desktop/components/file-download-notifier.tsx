"use client";

import { shareFileOnIOS } from "@flow-like/flow-like-ui/components/storage/save-download";
import { useTranslation } from "@flow-like/locales";
import { listen } from "@tauri-apps/api/event";
import { readFile } from "@tauri-apps/plugin-fs";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { useEffect } from "react";
import { toast } from "sonner";
import { useRevealLabel } from "../hooks/use-reveal-label";

/** `DownloadOutcome` in `downloads.rs`, for a download a page in this window started. */
type DownloadOutcome =
	| { status: "saved"; name: string; path: string }
	| { status: "staged"; name: string; path: string }
	| { status: "failed"; name: string };

const FINISHED_EVENT = "download:finished";

/** iOS has no save dialog for a finished file; the share sheet's "Save to Files" is the way out. */
async function offerStagedFile(name: string, path: string): Promise<boolean> {
	const bytes = await readFile(path);
	return shareFileOnIOS(new Blob([bytes]), name);
}

/** Tells the person where each download went, or that it failed. */
export function FileDownloadNotifier() {
	const { t } = useTranslation("common");
	const revealLabel = useRevealLabel();

	useEffect(() => {
		const failed = (name: string) =>
			toast.error(t("downloadFailed", "Download failed"), {
				description: name,
			});

		const unlisten = listen<DownloadOutcome>(FINISHED_EVENT, ({ payload }) => {
			switch (payload.status) {
				case "saved": {
					const { path } = payload;
					toast.success(t("downloadComplete", "Download Complete"), {
						description: payload.name,
						action: {
							label: revealLabel,
							onClick: () => {
								revealItemInDir(path).catch((error) =>
									console.warn(`Showing ${path} failed:`, error),
								);
							},
						},
					});
					return;
				}
				case "staged":
					offerStagedFile(payload.name, payload.path)
						.then((offered) => {
							if (!offered) failed(payload.name);
						})
						.catch((error) => {
							console.error(`Offering ${payload.path} failed:`, error);
							failed(payload.name);
						});
					return;
				case "failed":
					failed(payload.name);
			}
		});
		return () => {
			void unlisten.then((stop) => stop());
		};
	}, [t, revealLabel]);

	return null;
}
