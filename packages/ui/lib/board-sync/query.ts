import {
	type QueryClient,
	type QueryKey,
	replaceEqualDeep,
} from "@tanstack/react-query";
import { stabilizeDisplayMedia } from "../stable-asset-url";
import { isBoardSnapshot } from "./identity";

/**
 * Structural sharing for every query. Board snapshots keep their sync identity.
 * Everything else merges normally after re-signed artwork URLs collapse onto the
 * ones already shown, so a refetch that only re-signed an avatar is a no-op
 * instead of a re-render that drops every image to its placeholder.
 */
export function shareQueryData(previous: unknown, next: unknown): unknown {
	return isBoardSnapshot(next)
		? next
		: replaceEqualDeep(previous, stabilizeDisplayMedia(next));
}

export function setSnapshotQueryData<T>(
	client: QueryClient,
	queryKey: QueryKey,
	data: T,
): void {
	if (isBoardSnapshot(data)) {
		// Command responses can arrive before a query observer mounts.
		const query = client.getQueryCache().build(client, { queryKey });
		query.setOptions({
			...query.options,
			structuralSharing: shareQueryData,
		});
	}
	client.setQueryData(queryKey, data);
}
