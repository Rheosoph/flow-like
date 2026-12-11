"use client";

import { ForkAppCard } from "@flow-like/flow-like-ui/components/settings/forking/fork-app-card";
import { ProjectSettingsPage } from "@flow-like/flow-like-ui/components/settings/project-settings/project-settings-page";
import { useRouter } from "next/navigation";

export default function Page() {
	const router = useRouter();
	return (
		<ProjectSettingsPage
			onDeleted={() => router.push("/library")}
			forkAction={(app, appName) => (
				<ForkAppCard appId={app.id} appName={appName} target="online" />
			)}
		/>
	);
}
