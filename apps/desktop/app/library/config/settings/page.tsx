"use client";

import {
	Button,
	Card,
	type IApp,
	IAppVisibility,
} from "@flow-like/flow-like-ui";
import { ProjectSettingsPage } from "@flow-like/flow-like-ui/components/settings/project-settings/project-settings-page";
import { useTranslation } from "@flow-like/locales";
import { DownloadIcon } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import ExportAppDialog from "../../components/ExportAppDialog";
import { ForkAppButton } from "../fork-app-button";

/** Export writes the local copy to a file, which only an offline app owns whole. */
function ExportAppCard({ app }: Readonly<{ app: IApp }>) {
	const { t } = useTranslation("common");
	const [open, setOpen] = useState(false);
	if (app.visibility !== IAppVisibility.Offline) return null;
	return (
		<Card className="flex-row flex-wrap items-center gap-4 px-5 py-4">
			<div className="min-w-0 flex-1 space-y-0.5">
				<div className="text-sm font-semibold">
					{t("exportApplication", "Export Application")}
				</div>
				<p className="text-xs text-muted-foreground">
					{t(
						"exportTheApplicationToAFileForBackupOrSharing",
						"Export the application to a file for backup or sharing.",
					)}
				</p>
			</div>
			<Button variant="outline" size="sm" onClick={() => setOpen(true)}>
				<DownloadIcon className="size-4" />
				{t("exportApp", "Export App")}
			</Button>
			<ExportAppDialog appId={app.id} open={open} onOpenChange={setOpen} />
		</Card>
	);
}

export default function Page() {
	const router = useRouter();
	return (
		<ProjectSettingsPage
			onDeleted={() => router.push("/library")}
			forkAction={(app, appName) => (
				<ForkAppButton localApp={app} appName={appName} />
			)}
			exportAction={(app) => <ExportAppCard app={app} />}
		/>
	);
}
