"use client";

import { GovernanceModelsPage } from "@flow-like/flow-like-ui";
import { Suspense } from "react";

export default function Page() {
	return (
		<Suspense fallback={null}>
			<GovernanceModelsPage />
		</Suspense>
	);
}
