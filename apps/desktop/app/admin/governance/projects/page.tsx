"use client";

import {
	GovernanceProjectPage,
	GovernanceProjectsPage,
} from "@flow-like/flow-like-ui";
import { useSearchParams } from "next/navigation";
import { Suspense } from "react";

function GovernanceProjectsRoute() {
	const appId = useSearchParams().get("id");
	return appId ? (
		<GovernanceProjectPage appId={appId} />
	) : (
		<GovernanceProjectsPage />
	);
}

export default function Page() {
	return (
		<Suspense fallback={null}>
			<GovernanceProjectsRoute />
		</Suspense>
	);
}
