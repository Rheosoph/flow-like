"use client";

import { govHref } from "@flow-like/flow-like-ui";
import { useRouter, useSearchParams } from "next/navigation";
import { Suspense, useEffect } from "react";

function legacyAiActTarget(params: URLSearchParams) {
	const appId = params.get("id");
	if (appId) return govHref.project(appId, "compliance");
	if (params.get("tab") === "registry") {
		const provider = params.get("provider");
		const modelId = params.get("modelId");
		return govHref.models(
			provider && modelId ? `${provider}/${modelId}` : undefined,
		);
	}
	return govHref.aiAct();
}

function LegacyAiActRedirect() {
	const router = useRouter();
	const query = useSearchParams().toString();

	useEffect(() => {
		router.replace(legacyAiActTarget(new URLSearchParams(query)));
	}, [query, router]);

	return null;
}

export default function Page() {
	return (
		<Suspense fallback={null}>
			<LegacyAiActRedirect />
		</Suspense>
	);
}
