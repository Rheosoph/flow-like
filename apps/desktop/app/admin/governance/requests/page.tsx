"use client";

import { govHref } from "@flow-like/flow-like-ui";
import { useRouter, useSearchParams } from "next/navigation";
import { Suspense, useEffect } from "react";

function LegacyRequestsRedirect() {
	const router = useRouter();
	const requestId = useSearchParams().get("id");

	useEffect(() => {
		router.replace(
			govHref.reviews(requestId ? `publication:${requestId}` : undefined),
		);
	}, [requestId, router]);

	return null;
}

export default function Page() {
	return (
		<Suspense fallback={null}>
			<LegacyRequestsRedirect />
		</Suspense>
	);
}
