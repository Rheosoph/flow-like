"use client";

import { GovernanceOverviewPage, govHref } from "@flow-like/flow-like-ui";
import { useRouter, useSearchParams } from "next/navigation";
import { Suspense, useEffect } from "react";

function GovernanceOverviewRoute() {
	const router = useRouter();
	const legacyRequestId = useSearchParams().get("id");

	useEffect(() => {
		if (legacyRequestId)
			router.replace(govHref.reviews(`publication:${legacyRequestId}`));
	}, [legacyRequestId, router]);

	if (legacyRequestId) return null;
	return <GovernanceOverviewPage />;
}

export default function Page() {
	return (
		<Suspense fallback={null}>
			<GovernanceOverviewRoute />
		</Suspense>
	);
}
