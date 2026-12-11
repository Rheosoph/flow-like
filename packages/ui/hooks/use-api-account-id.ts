"use client";

import {
	QueryClient,
	QueryClientContext,
	useQuery,
} from "@tanstack/react-query";
import { useContext } from "react";
import { AuthContext } from "react-oidc-context";
import { accountQueryDeps } from "../lib/account-query";
import { getApiOrigin } from "../lib/api-url";
import { useBackend } from "../state/backend-state";

// Standalone read-only renderers can mount without an application query provider.
// This client never fetches or stores an account response.
const disconnectedClient = new QueryClient();
// Hosts and harnesses without a user state read no account.
const noUserState = {};

/** Server ownership uses /user/info.id. ID-token subjects may be pairwise per client. */
export function useApiAccountId(): string | undefined {
	const backend = useBackend();
	const client = useContext(QueryClientContext);
	const auth = useContext(AuthContext) ?? {
		isAuthenticated: false,
		user: null,
	};
	const userState: Partial<typeof backend.userState> | undefined =
		backend.userState;
	const getInfo = userState?.getInfo;
	const enabled = Boolean(
		getInfo && client && auth.isAuthenticated && auth.user?.access_token,
	);
	const query = useQuery(
		{
			queryKey: [
				getInfo?.name || "backendFn",
				...accountQueryDeps(
					userState ?? noUserState,
					auth,
					getApiOrigin(backend.profile),
				),
			],
			queryFn: () => backend.userState.getInfo(),
			enabled,
			staleTime: 5 * 60_000,
			retry: false,
			persister: undefined,
			placeholderData: undefined,
			meta: { persist: false },
		},
		client ?? disconnectedClient,
	);
	const id = query.data?.id;
	return enabled && typeof id === "string" && id.length > 0 ? id : undefined;
}
