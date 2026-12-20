"use client";

import {
	QueryClient,
	QueryClientContext,
	useQuery,
} from "@tanstack/react-query";
import { useContext, useEffect, useMemo } from "react";
import { AuthContext } from "react-oidc-context";
import { accountQueryDeps } from "../lib/account-query";
import { getApiOrigin } from "../lib/api-url";
import { isRecord } from "../lib/response-shape";
import { useBackend } from "../state/backend-state";

// Standalone read-only renderers can mount without an application query provider.
// This client never fetches or stores an account response.
const disconnectedClient = new QueryClient();
// Hosts and harnesses without a user state read no account.
const noUserState = {};

const REMEMBERED_ACCOUNT_IDS = "flow-like.api-account-ids.v1";
const MAX_REMEMBERED_ACCOUNTS = 8;

function rememberedAccountIds(): Record<string, unknown> {
	try {
		const parsed: unknown = JSON.parse(
			localStorage.getItem(REMEMBERED_ACCOUNT_IDS) ?? "{}",
		);
		return isRecord(parsed) ? parsed : {};
	} catch {
		return {};
	}
}

function rememberedAccountId(session: string): string | undefined {
	const id = rememberedAccountIds()[session];
	return typeof id === "string" && id.length > 0 ? id : undefined;
}

function rememberAccountId(session: string, id: string) {
	const ids = rememberedAccountIds();
	if (ids[session] === id) return;
	delete ids[session];
	const kept = Object.entries(ids).slice(-(MAX_REMEMBERED_ACCOUNTS - 1));
	try {
		localStorage.setItem(
			REMEMBERED_ACCOUNT_IDS,
			JSON.stringify(Object.fromEntries([...kept, [session, id]])),
		);
	} catch {
		// Best effort: without it the next start waits for /user/info again.
	}
}

/**
 * Server ownership uses /user/info.id. ID-token subjects may be pairwise per client. The ID this
 * session's hub, issuer and subject last had stands in until /user/info answers, so a start or a
 * push tap knows whose bots are whose before the hub does, offline too.
 */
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
	const hub = getApiOrigin(backend.profile);
	const query = useQuery(
		{
			queryKey: [
				getInfo?.name || "backendFn",
				...accountQueryDeps(userState ?? noUserState, auth, hub),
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
	const subject = auth.user?.profile.sub;
	const session =
		enabled && subject
			? JSON.stringify([hub, auth.user?.profile.iss ?? null, subject])
			: null;
	const remembered = useMemo(
		() => (session ? rememberedAccountId(session) : undefined),
		[session],
	);
	const fetched = query.data?.id;
	const fetchedId =
		typeof fetched === "string" && fetched.length > 0 ? fetched : undefined;
	useEffect(() => {
		if (session && fetchedId) rememberAccountId(session, fetchedId);
	}, [session, fetchedId]);
	if (!enabled) return undefined;
	return query.data ? fetchedId : remembered;
}
