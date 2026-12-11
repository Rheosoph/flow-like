"use client";

import { useTranslation } from "@flow-like/locales";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useCallback, useMemo } from "react";
import { Skeleton } from "../../../ui/skeleton";
import { QueryErrorState } from "../admin-usage-shared";
import { useGovReview, useGovReviews } from "./api";
import { parseReviewKind } from "./reviews-copy";
import { ReviewDecisionPanel } from "./reviews-decision";
import { ReviewDetailColumn, ReviewDetailSkeleton } from "./reviews-detail";
import { ReviewQueue } from "./reviews-queue";
import { GovernanceShell } from "./shell";
import type { GovReviewKind } from "./types";

export function GovernanceReviewsPage() {
	const { t } = useTranslation("admin");
	const router = useRouter();
	const pathname = usePathname();
	const searchParams = useSearchParams();
	const kind = parseReviewKind(searchParams.get("kind"));
	const urlId = searchParams.get("id");

	const reviews = useGovReviews(kind);
	const items = useMemo(
		() => (reviews.isPlaceholderData ? [] : (reviews.data?.items ?? [])),
		[reviews.data, reviews.isPlaceholderData],
	);
	const selectedId = urlId ?? items[0]?.id ?? null;
	const review = useGovReview(selectedId);

	const replaceParams = useCallback(
		(patch: Record<string, string | null>) => {
			const params = new URLSearchParams(searchParams.toString());
			for (const [key, value] of Object.entries(patch)) {
				if (value) params.set(key, value);
				else params.delete(key);
			}
			const query = params.toString();
			router.replace(query ? `${pathname}?${query}` : pathname, {
				scroll: false,
			});
		},
		[router, pathname, searchParams],
	);

	const selectReview = useCallback(
		(id: string | null) => replaceParams({ id }),
		[replaceParams],
	);

	const changeKind = useCallback(
		(next: GovReviewKind | "all") =>
			replaceParams({ kind: next === "all" ? null : next, id: null }),
		[replaceParams],
	);

	const selectNext = useCallback(() => {
		const index = items.findIndex((item) => item.id === selectedId);
		const next =
			index >= 0 ? (items[index + 1] ?? items[index - 1]) : undefined;
		selectReview(next?.id ?? null);
	}, [items, selectedId, selectReview]);

	const queueEmpty =
		!reviews.isPending && !reviews.isError && items.length === 0;

	return (
		<GovernanceShell section="reviews" flush>
			<div className="flex min-h-0 flex-1 flex-col overflow-y-auto lg:flex-row lg:overflow-hidden">
				<ReviewQueue
					kind={kind}
					onKindChange={changeKind}
					data={reviews.isPlaceholderData ? undefined : reviews.data}
					isLoading={reviews.isPending || reviews.isPlaceholderData}
					error={reviews.error}
					isFetching={reviews.isFetching}
					onRetry={() => void reviews.refetch()}
					selectedId={selectedId}
					onSelect={selectReview}
				/>

				<div className="min-w-0 flex-1 lg:overflow-y-auto">
					{!selectedId ? (
						reviews.isPending || reviews.isPlaceholderData ? (
							<ReviewDetailSkeleton />
						) : (
							<p className="px-7 py-10 text-sm text-muted-foreground">
								{queueEmpty
									? t(
											"govReviewsEmptyDetail",
											"Nothing waits for review. Publishing requests, suites, assessments and new models show up here when someone sends them.",
										)
									: t("govReviewsPick", "Pick a review from the queue.")}
							</p>
						)
					) : review.isPending ? (
						<ReviewDetailSkeleton />
					) : review.isError || !review.data ? (
						<div className="px-4 py-6 sm:px-7">
							<QueryErrorState
								message={
									review.error?.message ||
									t(
										"govReviewsDetailFailed",
										"This review could not be loaded.",
									)
								}
								onRetry={() => void review.refetch()}
								retrying={review.isFetching}
							/>
						</div>
					) : (
						<ReviewDetailColumn detail={review.data} />
					)}
				</div>

				{selectedId && (review.isPending || review.data) ? (
					<aside
						aria-label={t("govReviewsDecision", "Decision")}
						className="shrink-0 border-t bg-card px-5 py-6 lg:w-[360px] lg:overflow-y-auto lg:border-t-0 lg:border-l"
					>
						{review.data ? (
							<ReviewDecisionPanel
								detail={review.data}
								onDecided={selectNext}
							/>
						) : (
							<DecisionSkeleton />
						)}
					</aside>
				) : null}
			</div>
		</GovernanceShell>
	);
}

function DecisionSkeleton() {
	return (
		<div className="flex flex-col gap-4">
			<Skeleton className="h-5 w-24" />
			<Skeleton className="h-4 w-full" />
			<Skeleton className="h-4 w-5/6" />
			<Skeleton className="h-14 w-full" />
			<Skeleton className="h-14 w-full" />
			<Skeleton className="h-14 w-full" />
			<Skeleton className="h-11 w-full" />
		</div>
	);
}
