"use client";

import {
	keepPreviousData,
	useMutation,
	useQuery,
	useQueryClient,
} from "@tanstack/react-query";
import { useInvoke } from "../../../../hooks/use-invoke";
import type { IAssessmentPolicy } from "../../../../lib/board-assessment";
import { useBackend } from "../../../../state/backend-state";
import type {
	GovAcceptanceBody,
	GovActivityEntry,
	GovActivityList,
	GovAiActOverview,
	GovAssessmentPolicy,
	GovDecisionBody,
	GovDecisionResponse,
	GovFindingAcceptance,
	GovModel,
	GovModelBody,
	GovModelList,
	GovOverview,
	GovProjectDetail,
	GovProjectFindings,
	GovProjectList,
	GovProjectView,
	GovReviewDetail,
	GovReviewKind,
	GovReviewList,
	GovRuleList,
} from "./types";

export const GOV_QUERY_ROOT = ["admin", "governance-v2"] as const;

function useGovProfile() {
	const backend = useBackend();
	return useInvoke(backend.userState.getProfile, backend.userState, []);
}

function useGovGet<T>(
	key: readonly unknown[],
	path: string | null,
	options?: {
		keepPrevious?: boolean;
		refetchInterval?: number;
		enabled?: boolean;
		meta?: Record<string, unknown>;
		staleTime?: number;
	},
) {
	const backend = useBackend();
	const profile = useGovProfile();
	return useQuery<T>({
		queryKey: [...GOV_QUERY_ROOT, ...key],
		queryFn: async () => {
			if (!profile.data || !path) throw new Error("Profile not loaded");
			return backend.apiState.get<T>(profile.data, path);
		},
		enabled: !!profile.data && !!path && options?.enabled !== false,
		placeholderData: options?.keepPrevious ? keepPreviousData : undefined,
		refetchInterval: options?.refetchInterval,
		meta: options?.meta,
		staleTime: options?.staleTime,
	});
}

function query(params: Record<string, string | number | null | undefined>) {
	const entries = Object.entries(params).filter(
		(entry): entry is [string, string | number] =>
			entry[1] !== null && entry[1] !== undefined && entry[1] !== "",
	);
	if (entries.length === 0) return "";
	return `?${new URLSearchParams(entries.map(([k, v]) => [k, String(v)])).toString()}`;
}

/**
 * Also read by the Control center, whose Refresh button refetches `adminDashboard` queries.
 * Fresh as long as the server's shared register snapshot (5 min).
 */
export function useGovOverview(enabled = true) {
	return useGovGet<GovOverview>(["overview"], "admin/governance/overview", {
		refetchInterval: 300_000,
		staleTime: 300_000,
		enabled,
		meta: { adminDashboard: true },
	});
}

export interface GovProjectsParams {
	view: GovProjectView;
	q: string;
	page: number;
	pageSize: number;
}

export function useGovProjects(params: GovProjectsParams) {
	return useGovGet<GovProjectList>(
		["projects", params],
		`admin/governance/projects${query({ ...params })}`,
		{ keepPrevious: true },
	);
}

export function useGovProject(appId: string | null) {
	return useGovGet<GovProjectDetail>(
		["project", appId],
		appId ? `admin/governance/projects/${encodeURIComponent(appId)}` : null,
	);
}

export function useGovReviews(kind: GovReviewKind | "all") {
	return useGovGet<GovReviewList>(
		["reviews", kind],
		`admin/governance/reviews${query({ kind: kind === "all" ? null : kind })}`,
		{ keepPrevious: true },
	);
}

export function useGovReview(id: string | null) {
	return useGovGet<GovReviewDetail>(
		["review", id],
		id ? `admin/governance/reviews/${encodeURIComponent(id)}` : null,
	);
}

export function useGovModels() {
	return useGovGet<GovModelList>(["models"], "admin/governance/models");
}

export function useGovAiAct() {
	return useGovGet<GovAiActOverview>(["ai-act"], "admin/governance/ai-act");
}

export function useGovRules() {
	return useGovGet<GovRuleList>(["rules"], "admin/governance/rules");
}

function findingsPath(appId: string) {
	return `admin/governance/projects/${encodeURIComponent(appId)}/findings`;
}

export function useGovProjectFindings(appId: string | null) {
	return useGovGet<GovProjectFindings>(
		["project-findings", appId],
		appId ? findingsPath(appId) : null,
	);
}

export function useGovAssessmentPolicy() {
	return useGovGet<GovAssessmentPolicy>(
		["assessment-policy"],
		"admin/governance/assessment-policy",
	);
}

export function useGovActivity(
	category: GovActivityEntry["category"] | "all",
	cursor: string | null,
) {
	return useGovGet<GovActivityList>(
		["activity", category, cursor],
		`admin/governance/activity${query({
			category: category === "all" ? null : category,
			cursor,
		})}`,
		{ keepPrevious: true },
	);
}

function useGovMutation<TBody, TResult>(
	method: "post" | "put" | "del",
	path: (body: TBody) => string,
	onSaved?: (result: TResult) => void,
) {
	const backend = useBackend();
	const profile = useGovProfile();
	const queryClient = useQueryClient();
	return useMutation<TResult, Error, TBody>({
		mutationFn: async (body) => {
			if (!profile.data) throw new Error("Profile not loaded");
			if (method === "del")
				return backend.apiState.del<TResult>(profile.data, path(body));
			return backend.apiState[method]<TResult>(profile.data, path(body), body);
		},
		onSuccess: async (result) => {
			onSaved?.(result);
			await queryClient.invalidateQueries({ queryKey: GOV_QUERY_ROOT });
		},
	});
}

export function useGovDecision(reviewId: string) {
	return useGovMutation<GovDecisionBody, GovDecisionResponse>(
		"post",
		() => `admin/governance/reviews/${encodeURIComponent(reviewId)}/decision`,
	);
}

export function useGovSaveModel() {
	return useGovMutation<GovModelBody, GovModel>(
		"put",
		() => "admin/governance/models",
	);
}

type InterfaceApproval = { approved: boolean };

export function useGovInterfaceApproval(appId: string) {
	const client = useQueryClient();
	return useGovMutation<InterfaceApproval, InterfaceApproval>(
		"put",
		() =>
			`admin/governance/projects/${encodeURIComponent(appId)}/interface-approval`,
		({ approved }) => {
			// Keep the confirmed setting visible even if refreshing the project fails.
			client.setQueryData<GovProjectDetail>(
				[...GOV_QUERY_ROOT, "project", appId],
				(detail) => detail && { ...detail, interfaceApproved: approved },
			);
		},
	);
}

export function useGovAcceptFinding(appId: string) {
	return useGovMutation<GovAcceptanceBody, GovFindingAcceptance>(
		"post",
		() => `${findingsPath(appId)}/acceptances`,
	);
}

export function useGovRevokeAcceptance(appId: string) {
	return useGovMutation<string, unknown>(
		"del",
		(id) => `${findingsPath(appId)}/acceptances/${encodeURIComponent(id)}`,
	);
}

export function useGovSaveAssessmentPolicy() {
	return useGovMutation<IAssessmentPolicy, unknown>(
		"put",
		() => "admin/governance/assessment-policy",
	);
}
