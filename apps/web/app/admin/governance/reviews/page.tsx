"use client";

import { GovernanceReviewsPage } from "@flow-like/flow-like-ui";
import { Suspense } from "react";

export default function Page() {
	return (
		<Suspense fallback={null}>
			<GovernanceReviewsPage />
		</Suspense>
	);
}
