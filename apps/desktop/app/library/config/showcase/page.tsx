"use client";

import { useRouter, useSearchParams } from "next/navigation";
import { useEffect } from "react";

/**
 * The Store page became the last section of Listing. A static export has no
 * server redirects, so this forwards on the client and keeps `?id=`.
 */
export default function Page() {
	const router = useRouter();
	const searchParams = useSearchParams();

	useEffect(() => {
		router.replace(
			`/library/config/listing?${searchParams.toString()}#store-page`,
		);
	}, [router, searchParams]);

	return null;
}
