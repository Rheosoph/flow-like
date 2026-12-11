"use client";

import { ProjectDashboard } from "@flow-like/flow-like-ui/components/settings/dashboard";
import { useSearchParams } from "next/navigation";

export default function LibraryConfigPage() {
	const searchParams = useSearchParams();
	return <ProjectDashboard appId={searchParams.get("id") ?? ""} />;
}
