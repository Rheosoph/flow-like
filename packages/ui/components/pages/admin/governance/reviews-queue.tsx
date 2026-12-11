"use client";

import { useTranslation } from "@flow-like/locales";
import { useId } from "react";
import { cn } from "../../../../lib/utils";
import { RelativeTime } from "../../../ui/relative-time";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../../../ui/select";
import { Skeleton } from "../../../ui/skeleton";
import { QueryErrorState } from "../admin-usage-shared";
import { StatusChip } from "./chips";
import { REVIEW_KINDS, isOnHold, useReviewKindLabel } from "./reviews-copy";
import type { GovReviewItem, GovReviewKind, GovReviewList } from "./types";

export function ReviewQueue({
	kind,
	onKindChange,
	data,
	isLoading,
	error,
	isFetching,
	onRetry,
	selectedId,
	onSelect,
}: {
	kind: GovReviewKind | "all";
	onKindChange: (kind: GovReviewKind | "all") => void;
	data: GovReviewList | undefined;
	isLoading: boolean;
	error: Error | null;
	isFetching: boolean;
	onRetry: () => void;
	selectedId: string | null;
	onSelect: (id: string) => void;
}) {
	const { t } = useTranslation("admin");
	const kindLabel = useReviewKindLabel();
	const selectId = useId();
	const count = (key: GovReviewKind | "all") => data?.counts[key] ?? 0;

	return (
		<aside
			aria-label={t("govReviewsQueue", "Queue")}
			className="flex min-h-0 shrink-0 flex-col border-b bg-card lg:w-[320px] lg:border-r lg:border-b-0"
		>
			<div className="flex flex-col gap-2.5 px-4 pt-5 pb-3">
				<h1 className="text-lg font-semibold">
					{t("govReviewsTitle", "Reviews")}
				</h1>
				<label htmlFor={selectId} className="sr-only">
					{t("govReviewsType", "Type")}
				</label>
				<Select
					value={kind}
					onValueChange={(value) =>
						onKindChange(value as GovReviewKind | "all")
					}
				>
					<SelectTrigger id={selectId} className="h-9 w-full">
						<SelectValue />
					</SelectTrigger>
					<SelectContent>
						<SelectItem value="all">
							{t("govReviewsAllTypes", "All types ({{count}})", {
								count: count("all"),
							})}
						</SelectItem>
						{REVIEW_KINDS.map((id) => (
							<SelectItem key={id} value={id}>
								{kindLabel(id, true)} ({count(id)})
							</SelectItem>
						))}
					</SelectContent>
				</Select>
			</div>
			<div className="max-h-[40vh] min-h-0 flex-1 overflow-y-auto lg:max-h-none">
				{isLoading ? (
					<QueueSkeleton />
				) : error ? (
					<div className="p-4">
						<QueryErrorState
							message={
								error.message ||
								t("govReviewsLoadFailed", "The queue could not be loaded.")
							}
							onRetry={onRetry}
							retrying={isFetching}
						/>
					</div>
				) : !data || data.items.length === 0 ? (
					<p className="px-4 py-8 text-sm text-muted-foreground">
						{t("govReviewsEmpty", "Nothing waits for review.")}
					</p>
				) : (
					<ul className="m-0 list-none p-0">
						{data.items.map((item) => (
							<QueueItem
								key={item.id}
								item={item}
								current={item.id === selectedId}
								onSelect={onSelect}
							/>
						))}
					</ul>
				)}
			</div>
		</aside>
	);
}

function QueueItem({
	item,
	current,
	onSelect,
}: {
	item: GovReviewItem;
	current: boolean;
	onSelect: (id: string) => void;
}) {
	const { t } = useTranslation("admin");
	const kindLabel = useReviewKindLabel();
	const requester = item.requestedBy?.name;
	return (
		<li>
			<button
				type="button"
				aria-current={current ? "true" : undefined}
				onClick={() => onSelect(item.id)}
				className={cn(
					"flex w-full flex-col gap-1 border-t px-4 py-3 text-left transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
					current &&
						"bg-primary/5 shadow-[inset_3px_0_0_var(--primary)] hover:bg-primary/5",
				)}
			>
				<span className="flex w-full items-start gap-2">
					<span className="min-w-0 flex-1 text-sm font-semibold break-words">
						{item.title}
					</span>
					<RelativeTime
						value={item.requestedAt}
						style="short"
						className="shrink-0 text-xs whitespace-nowrap text-muted-foreground"
					/>
				</span>
				<span className="flex w-full flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
					<span className="min-w-0 flex-1">
						{requester
							? t("govReviewsKindFrom", "{{kind}} · {{name}}", {
									kind: kindLabel(item.kind),
									name: requester,
								})
							: kindLabel(item.kind)}
					</span>
					{isOnHold(item.status) ? (
						<StatusChip tone="muted">
							{t("govReviewsOnHold", "On hold")}
						</StatusChip>
					) : null}
				</span>
			</button>
		</li>
	);
}

function QueueSkeleton() {
	return (
		<div className="flex flex-col gap-3 px-4 py-3">
			{Array.from({ length: 5 }, (_, index) => (
				// biome-ignore lint/suspicious/noArrayIndexKey: static placeholders
				<div key={index} className="flex flex-col gap-1.5">
					<Skeleton className="h-4 w-3/4" />
					<Skeleton className="h-3 w-1/2" />
				</div>
			))}
		</div>
	);
}
