import type {
	AppCommentsResponse,
	IApp,
	IAppCategory,
	IAppState,
	IAppVisibility,
	IBoard,
	IMetadata,
	IPurchaseResponse,
	UpsertAppCommentRequest,
	UpsertAppCommentResponse,
} from "@flow-like/flow-like-ui";
import { IExecutionStage, ILogLevel } from "@flow-like/flow-like-ui";
import type { IGroup } from "@flow-like/flow-like-ui";
import {
	exploreRequestPath,
	exploreSearchRequestPath,
	parseExploreSearch,
	parseResolvedExplore,
	toExploreError,
} from "@flow-like/flow-like-ui/components/store/explore/explore-model";
import type {
	ExploreQuery,
	ExploreSearchQuery,
	ExploreSearchResponse,
	ResolvedExplore,
} from "@flow-like/flow-like-ui/components/store/explore/explore-types";
import { isMissingResourceError } from "@flow-like/flow-like-ui/lib/api-error";
import { fetchAllAppPages } from "@flow-like/flow-like-ui/lib/app-listing";
import { uploadArtwork } from "@flow-like/flow-like-ui/lib/artwork-upload";
import {
	type IForkJobView,
	resolveOnlineFork,
} from "@flow-like/flow-like-ui/lib/fork-job";
import type { IAppLegalLinks } from "@flow-like/flow-like-ui/lib/legal-links";
import { usablePackagePins } from "@flow-like/flow-like-ui/lib/package-license";
import { asArray } from "@flow-like/flow-like-ui/lib/response-shape";
import type { IAppSearchSort } from "@flow-like/flow-like-ui/lib/schema/app/app-search-query";
import type {
	IBeginOfflineForkBody,
	IBeginOfflineForkResponse,
	IForkPolicy,
	IForkPreviewResponse,
	IForkPreviewTarget,
	IForkSettings,
	IOnlineForkBody,
	IOnlineForkResponse,
	IUpstreamRequest,
	IUpstreamReview,
} from "@flow-like/flow-like-ui/lib/schema/app/fork";
import {
	type IAppShowcase,
	type IAppShowcaseSettings,
	mergeShowcaseSettings,
	normalizeShowcase,
} from "@flow-like/flow-like-ui/lib/schema/app/showcase";
import type { AppPackage } from "@flow-like/flow-like-ui/lib/schema/wasm";
import {
	stabilizeMetadata,
	stabilizeMetadataEntries,
} from "@flow-like/flow-like-ui/lib/stable-asset-url";
import type { IMediaItem } from "@flow-like/flow-like-ui/state/backend-state/app-state";
import { createId } from "@paralleldrive/cuid2";
import { currentRelativeUrl } from "../return-url";
import {
	type WebBackendRef,
	apiDelete,
	apiGet,
	apiPatch,
	apiPost,
	apiPut,
	requireApiAccountId,
} from "./api-utils";

export class WebAppState implements IAppState {
	constructor(private readonly backend: WebBackendRef) {}

	private normalizeAppCommentsResponse(response: {
		comments: Array<{
			id: string;
			text: string;
			rating: number;
			userId?: string;
			user_id?: string;
			userName?: string | null;
			user_name?: string | null;
			userAvatar?: string | null;
			user_avatar?: string | null;
			createdAt?: string;
			created_at?: string;
			updatedAt?: string;
			updated_at?: string;
		}>;
		total: number;
		offset: number;
		limit: number;
	}): AppCommentsResponse {
		return {
			comments: response.comments.map((comment) => ({
				id: comment.id,
				text: comment.text,
				rating: comment.rating,
				userId: comment.userId ?? comment.user_id ?? "",
				userName: comment.userName ?? comment.user_name ?? undefined,
				userAvatar: comment.userAvatar ?? comment.user_avatar ?? undefined,
				createdAt: comment.createdAt ?? comment.created_at ?? "",
				updatedAt: comment.updatedAt ?? comment.updated_at ?? "",
			})),
			total: response.total,
			offset: response.offset,
			limit: response.limit,
		};
	}

	async createApp(
		metadata: IMetadata,
		bits: string[],
		online: boolean,
		template?: IBoard,
	): Promise<IApp> {
		const app = await apiPut<IApp>(
			"apps/new",
			{ meta: metadata, bits },
			this.backend.auth,
		);

		// Create an initial board for the app (matching desktop behavior)
		const boardId = createId();
		await apiPut(
			`apps/${app.id}/board/${boardId}`,
			{
				name: template?.name ?? "Initial Board",
				description:
					template?.description ?? "A blank canvas ready for your ideas",
				log_level: ILogLevel.Info,
				stage: IExecutionStage.Dev,
				execution_mode: template?.execution_mode,
				template,
			},
			this.backend.auth,
		);

		return app;
	}

	async deleteApp(appId: string): Promise<void> {
		await apiDelete(`apps/${appId}`, this.backend.auth);
	}

	async leaveApp(appId: string): Promise<void> {
		const sub = await requireApiAccountId(this.backend);
		await apiDelete(
			`apps/${appId}/team/${encodeURIComponent(sub)}`,
			this.backend.auth,
		);
	}

	async searchApps(
		id?: string,
		query?: string,
		language?: string,
		category?: IAppCategory,
		author?: string,
		sort?: IAppSearchSort,
		tag?: string,
		offset?: number,
		limit?: number,
	): Promise<[IApp, IMetadata | undefined][]> {
		const params = new URLSearchParams();
		if (id) params.set("id", id);
		if (query) params.set("query", query);
		if (language) params.set("language", language);
		if (category) params.set("category", category);
		if (author) params.set("author", author);
		if (sort) params.set("sort", sort);
		if (tag) params.set("tag", tag);
		if (offset !== undefined) params.set("offset", offset.toString());
		if (limit !== undefined) params.set("limit", limit.toString());

		if (params.toString() === "") {
			return this.getApps();
		}

		return stabilizeMetadataEntries(
			await apiGet<[IApp, IMetadata | undefined][]>(
				`apps/search?${params}`,
				this.backend.auth,
			),
		);
	}

	private async fetchExplore(path: string): Promise<unknown> {
		try {
			return await apiGet<unknown>(path, this.backend.auth);
		} catch (error) {
			throw toExploreError(error);
		}
	}

	async getExplore(query: ExploreQuery): Promise<ResolvedExplore> {
		return parseResolvedExplore(
			await this.fetchExplore(exploreRequestPath(query, "web")),
		);
	}

	async searchExplore(
		query: ExploreSearchQuery,
	): Promise<ExploreSearchResponse> {
		return parseExploreSearch(
			await this.fetchExplore(exploreSearchRequestPath(query, "web")),
		);
	}

	async getStoreGroups(offset?: number, limit?: number): Promise<IGroup[]> {
		const params = new URLSearchParams();
		if (offset !== undefined) params.set("offset", offset.toString());
		if (limit !== undefined) params.set("limit", limit.toString());
		try {
			return await apiGet<IGroup[]>(
				`store/groups?${params}`,
				this.backend.auth,
			);
		} catch {
			return [];
		}
	}

	async getStoreGroup(groupId: string): Promise<IGroup> {
		return await apiGet<IGroup>(`store/groups/${groupId}`, this.backend.auth);
	}

	async getMyGroups(): Promise<IGroup[]> {
		return apiGet<IGroup[]>("user/groups", this.backend.auth);
	}

	async getApps(): Promise<[IApp, IMetadata | undefined][]> {
		return stabilizeMetadataEntries(
			await fetchAllAppPages((offset, limit) =>
				apiGet(`apps?offset=${offset}&limit=${limit}`, this.backend.auth),
			),
		);
	}

	async getApp(appId: string): Promise<IApp> {
		return apiGet<IApp>(`apps/${appId}`, this.backend.auth);
	}

	async getAppAuthoritative(appId: string): Promise<IApp> {
		return this.getApp(appId);
	}

	async updateApp(app: IApp): Promise<void> {
		await apiPut(`apps/${app.id}`, { app }, this.backend.auth);
	}

	async updateAppAuthoritative(app: IApp): Promise<void> {
		await apiPut(`apps/${app.id}`, { app }, this.backend.auth);
	}

	async readAppBuild(appId: string, buildId: string): Promise<unknown | null> {
		try {
			return await apiGet<unknown>(
				`apps/${appId}/flowpilot-builds/${buildId}`,
				this.backend.auth,
			);
		} catch (error) {
			if (isMissingResourceError(error)) return null;
			throw error;
		}
	}

	async writeAppBuild(
		appId: string,
		buildId: string,
		record: unknown,
		expectedRevision: number | null,
	): Promise<void> {
		await apiPut(
			`apps/${appId}/flowpilot-builds/${buildId}`,
			{ record, expected_revision: expectedRevision },
			this.backend.auth,
		);
	}

	async getAppMeta(appId: string, language?: string): Promise<IMetadata> {
		const params = language ? `?language=${language}` : "";
		return stabilizeMetadata(
			await apiGet<IMetadata>(`apps/${appId}/meta${params}`, this.backend.auth),
		);
	}

	async pushAppMeta(
		appId: string,
		metadata: IMetadata,
		language?: string,
	): Promise<void> {
		const params = language ? `?language=${language}` : "?language=en";
		await apiPut(`apps/${appId}/meta${params}`, metadata, this.backend.auth);
	}

	async pushAppMedia(
		appId: string,
		item: IMediaItem,
		file: File,
		language?: string,
	): Promise<void> {
		const extension = file.name.split(".").pop();
		const params = new URLSearchParams();
		params.set("item", item);
		params.set("extension", extension ?? "");
		if (language) params.set("language", language);

		params.set("completion", "true");
		const prepared = await apiPut<unknown>(
			`apps/${appId}/meta/media?${params}`,
			undefined,
			this.backend.auth,
		);
		await uploadArtwork(prepared, file, (uploadId) =>
			apiPost(
				`apps/${appId}/meta/media/${uploadId}/complete?${params}`,
				{},
				this.backend.auth,
			),
		);
	}

	async changeAppVisibility(
		appId: string,
		visibility: IAppVisibility,
	): Promise<void> {
		await apiPatch(
			`apps/${appId}/visibility`,
			{ visibility },
			this.backend.auth,
		);
	}

	async getAppStylesheet(appId: string): Promise<string | undefined> {
		const response = await apiGet<{ custom_css?: string | null }>(
			`apps/${appId}/settings/appearance`,
			this.backend.auth,
		);
		return response.custom_css ?? undefined;
	}

	async setAppStylesheet(appId: string, css: string): Promise<void> {
		await apiPatch(
			`apps/${appId}/settings/appearance`,
			{ custom_css: css },
			this.backend.auth,
		);
	}

	async getAppLegalLinks(appId: string): Promise<IAppLegalLinks> {
		return await apiGet<IAppLegalLinks>(
			`apps/${appId}/settings/legal`,
			this.backend.auth,
		);
	}

	async setAppLegalLinks(
		appId: string,
		links: IAppLegalLinks,
	): Promise<IAppLegalLinks> {
		return await apiPatch<IAppLegalLinks>(
			`apps/${appId}/settings/legal`,
			links,
			this.backend.auth,
		);
	}

	async getShowcaseSettings(appId: string): Promise<IAppShowcaseSettings> {
		const response = await apiGet<unknown>(
			`apps/${appId}/settings/showcase`,
			this.backend.auth,
		);
		return mergeShowcaseSettings(response);
	}

	async updateShowcaseSettings(
		appId: string,
		settings: IAppShowcaseSettings,
	): Promise<IAppShowcaseSettings> {
		const response = await apiPut<unknown>(
			`apps/${appId}/settings/showcase`,
			settings,
			this.backend.auth,
		);
		return mergeShowcaseSettings(response, settings);
	}

	async getShowcase(appId: string): Promise<IAppShowcase> {
		const response = await apiGet<unknown>(
			`apps/${appId}/showcase`,
			this.backend.auth,
		);
		return normalizeShowcase(appId, response);
	}

	async changeAppAllowForking(appId: string, allow: boolean): Promise<void> {
		await apiPatch(
			`apps/${appId}/settings/forking`,
			{ allow_forking: allow },
			this.backend.auth,
		);
	}

	async getForkSettings(appId: string): Promise<IForkSettings> {
		return apiGet<IForkSettings>(
			`apps/${appId}/settings/forking`,
			this.backend.auth,
		);
	}

	async changeAppForkPolicy(appId: string, policy: IForkPolicy): Promise<void> {
		await apiPatch(
			`apps/${appId}/settings/forking`,
			{ fork_policy: policy },
			this.backend.auth,
		);
	}

	async changeAppBotAccess(appId: string, refuseBots: boolean): Promise<void> {
		await apiPatch(
			`apps/${appId}/settings/bots`,
			{ refuse_bots: refuseBots },
			this.backend.auth,
		);
	}

	async mergeUpstream(
		appId: string,
		request: IUpstreamRequest,
	): Promise<IUpstreamReview> {
		return apiPost<IUpstreamReview>(
			`apps/${appId}/fork/upstream`,
			request,
			this.backend.auth,
		);
	}

	async getForkPreview(
		appId: string,
		target: IForkPreviewTarget,
	): Promise<IForkPreviewResponse> {
		return apiGet<IForkPreviewResponse>(
			`apps/${appId}/fork/preview?target=${target}`,
			this.backend.auth,
		);
	}

	async beginOfflineFork(
		appId: string,
		body: IBeginOfflineForkBody,
	): Promise<IBeginOfflineForkResponse> {
		return apiPost<IBeginOfflineForkResponse>(
			`apps/${appId}/fork/offline/begin`,
			body,
			this.backend.auth,
		);
	}

	async onlineFork(
		appId: string,
		body: IOnlineForkBody,
	): Promise<IOnlineForkResponse> {
		const response = await apiPost<IOnlineForkResponse | IForkJobView>(
			`apps/${appId}/fork`,
			body,
			this.backend.auth,
		);
		return resolveOnlineFork(response, (jobId) =>
			apiGet<IForkJobView>(`apps/fork/jobs/${jobId}`, this.backend.auth),
		);
	}

	async requestJoinApp(appId: string, comment?: string): Promise<void> {
		if (!this.backend.auth?.isAuthenticated) {
			await this.backend.auth?.signinRedirect({
				url_state: currentRelativeUrl(),
			});
			return;
		}
		await apiPut(`apps/${appId}/team/queue`, { comment }, this.backend.auth);
	}

	async purchaseApp(appId: string): Promise<IPurchaseResponse> {
		if (!this.backend.auth?.isAuthenticated) {
			await this.backend.auth?.signinRedirect({
				url_state: currentRelativeUrl(),
			});
			throw new Error("Sign in required to purchase an app.");
		}
		return apiPost<IPurchaseResponse>(
			`apps/${appId}/team/purchase`,
			{},
			this.backend.auth,
		);
	}

	async getAppComments(
		appId: string,
		offset?: number,
		limit?: number,
	): Promise<AppCommentsResponse> {
		const params = new URLSearchParams();
		if (offset != null) params.set("offset", String(offset));
		if (limit != null) params.set("limit", String(limit));
		const qs = params.toString();

		try {
			const response = await apiGet<{
				comments: Array<{
					id: string;
					text: string;
					rating: number;
					userId?: string;
					user_id?: string;
					userName?: string | null;
					user_name?: string | null;
					userAvatar?: string | null;
					user_avatar?: string | null;
					createdAt?: string;
					created_at?: string;
					updatedAt?: string;
					updated_at?: string;
				}>;
				total: number;
				offset: number;
				limit: number;
			}>(`apps/${appId}/comments${qs ? `?${qs}` : ""}`, this.backend.auth);

			return this.normalizeAppCommentsResponse(response);
		} catch {
			return { comments: [], total: 0, offset: 0, limit: 20 };
		}
	}

	async upsertAppComment(
		appId: string,
		body: UpsertAppCommentRequest,
	): Promise<UpsertAppCommentResponse> {
		const response = await apiPut<{ commentId?: string; comment_id?: string }>(
			`apps/${appId}/comments`,
			body,
			this.backend.auth,
		);

		return {
			commentId: response.commentId ?? response.comment_id ?? "",
		};
	}

	async deleteAppComment(appId: string, commentId: string): Promise<void> {
		await apiDelete(`apps/${appId}/comments/${commentId}`, this.backend.auth);
	}

	async recordAppActivity(appId: string): Promise<void> {
		await apiPost(`apps/${appId}/activity`, {}, this.backend.auth);
	}

	async listPackages(appId: string): Promise<Record<string, string>> {
		const packages = await apiGet<AppPackage[]>(
			`apps/${appId}/packages`,
			this.backend.auth,
		);
		return usablePackagePins(asArray(packages));
	}
}
