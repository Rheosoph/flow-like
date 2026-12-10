"use client";

import { govHref } from "@flow-like/flow-like-ui";
import { useRouter } from "next/navigation";
import { useEffect } from "react";

export default function Page() {
	const router = useRouter();

	useEffect(() => {
		router.replace(govHref.reviewsOfKind("suite"));
	}, [router]);

	return null;
}
