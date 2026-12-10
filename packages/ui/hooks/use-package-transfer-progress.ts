import { useEffect, useState } from "react";
import type { PackageTransferProgress } from "../lib/schema/wasm";
import { useBackend } from "../state/backend-state";

/** The download of one of `packageId`'s files that is running now, or null. */
export function usePackageTransferProgress(
	packageId: string | undefined,
): PackageTransferProgress | null {
	const registry = useBackend().registryState;
	const [progress, setProgress] = useState<PackageTransferProgress | null>(
		null,
	);
	useEffect(() => {
		setProgress(null);
		if (!packageId || !registry?.subscribeTransferProgress) return;
		return registry.subscribeTransferProgress((next) => {
			if (next.packageId === packageId) setProgress(next.done ? null : next);
		});
	}, [registry, packageId]);
	return progress;
}
