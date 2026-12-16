"use client";

import { useTranslation } from "@flow-like/locales";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
	AlertTriangleIcon,
	CheckCircle2Icon,
	GitPullRequestArrowIcon,
	Loader2Icon,
	LockIcon,
} from "lucide-react";
import { useId, useState } from "react";
import { apiErrorMessage } from "../../../lib/api-error";
import { getErrorMessage } from "../../../lib/error-message";
import { waitForPendingPageSaves } from "../../../lib/pending-page-saves";
import type {
	IUpstreamItem,
	IUpstreamRequest,
} from "../../../lib/schema/app/fork";
import { useBackend } from "../../../state/backend-state";
import { Badge } from "../../ui/badge";
import { Button } from "../../ui/button";
import { Checkbox } from "../../ui/checkbox";
import {
	Dialog,
	DialogBody,
	DialogClose,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	DialogTrigger,
} from "../../ui/dialog";
import { Label } from "../../ui/label";

function canMerge(item: IUpstreamItem) {
	return item.status === "add" || item.status === "update";
}

function UpstreamItem({
	item,
	selected,
	onSelect,
}: Readonly<{
	item: IUpstreamItem;
	selected: boolean;
	onSelect: (checked: boolean) => void;
}>) {
	const { t } = useTranslation("settings");
	const detailsId = useId();
	const kind = {
		board: t("flow", "Flow"),
		page: t("page", "Page"),
		widget: t("upstream.widget", "Widget"),
	}[item.kind];
	const status = {
		add: t("add", "Add"),
		update: t("upstream.update", "Update"),
		conflict: t("upstream.conflict", "Conflict"),
		untracked: t("upstream.untracked", "No shared version"),
		removed: t("upstream.removed", "Unavailable upstream"),
	}[item.status];
	const selectable = canMerge(item);
	const content = (
		<span className="flex min-w-0 flex-1 flex-col gap-1">
			<span className="flex flex-wrap items-center gap-2">
				<span className="text-xs font-normal text-muted-foreground">
					{kind}
				</span>
				<span className="min-w-0 wrap-anywhere">{item.name || item.key}</span>
				<Badge variant={selectable ? "secondary" : "outline"}>{status}</Badge>
			</span>
			{item.details.length > 0 && (
				<span
					id={detailsId}
					className="whitespace-pre-line wrap-anywhere text-xs font-normal leading-relaxed text-muted-foreground"
				>
					{item.details.join("\n")}
				</span>
			)}
		</span>
	);
	if (!selectable) {
		return (
			<div className="flex items-start gap-3 p-3 text-sm font-medium">
				{item.status === "conflict" ? (
					<AlertTriangleIcon aria-hidden className="mt-0.5 size-4 shrink-0" />
				) : (
					<LockIcon
						aria-hidden
						className="mt-0.5 size-4 shrink-0 text-muted-foreground"
					/>
				)}
				{content}
			</div>
		);
	}
	return (
		<Label className="flex cursor-pointer items-start gap-3 p-3 hover:bg-muted/50 has-[[data-state=checked]]:bg-primary/5">
			<Checkbox
				aria-label={`${status} · ${kind} · ${item.name || item.key}`}
				aria-describedby={item.details.length > 0 ? detailsId : undefined}
				checked={selected}
				onCheckedChange={(checked) => onSelect(checked === true)}
				className="mt-0.5"
			/>
			{content}
		</Label>
	);
}

export function UpstreamDialog({
	appId,
	sourceId,
}: Readonly<{ appId: string; sourceId: string }>) {
	const { t } = useTranslation("settings");
	const backend = useBackend();
	const client = useQueryClient();
	const [selected, setSelected] = useState<Set<string>>(new Set());
	const merge = useMutation({
		networkMode: "always",
		retry: false,
		mutationFn: async (request: IUpstreamRequest) => {
			await Promise.all([
				waitForPendingPageSaves(backend.pageState, appId),
				waitForPendingPageSaves(backend.pageState, sourceId),
			]);
			const review = await backend.appState
				.mergeUpstream(appId, request)
				.finally(() => {
					if (!request.selected?.length) return;
					// A lost response can still mean the project changed on the server.
					void client.invalidateQueries({
						predicate: ({ queryKey }) =>
							queryKey.includes(appId) ||
							queryKey[0] === backend.appState.getApps.name,
					});
				});
			if (
				review?.source_app_id !== sourceId ||
				!review.revision ||
				typeof review.has_base !== "boolean" ||
				!Array.isArray(review.items)
			) {
				throw new Error(
					t("upstream.stale", "The original changed. Check for updates again."),
				);
			}
			if (request.selected && review.applied !== request.selected.length) {
				throw new Error(
					t(
						"upstream.unconfirmed",
						"The project did not confirm all selected changes.",
					),
				);
			}
			return review;
		},
	});
	const applying = merge.variables?.selected !== undefined;
	const busy = merge.isPending && applying;
	const review = !applying ? merge.data : undefined;
	const available = review?.items.some(canMerge);
	const tracking = review && !review.has_base && selected.size === 0;
	function check() {
		setSelected(new Set());
		merge.mutate({});
	}
	function select(key: string, checked: boolean) {
		setSelected((previous) => {
			const next = new Set(previous);
			if (checked) next.add(key);
			else next.delete(key);
			return next;
		});
	}

	return (
		<Dialog
			open={!merge.isIdle}
			onOpenChange={(open) => {
				if (open) check();
				else if (!busy) merge.reset();
			}}
		>
			<DialogTrigger asChild>
				<Button type="button" variant="outline">
					<GitPullRequestArrowIcon aria-hidden />
					{t("upstream.check", "Check for updates")}
				</Button>
			</DialogTrigger>
			<DialogContent className="sm:max-w-xl" showCloseButton={false}>
				<DialogHeader>
					<DialogTitle>{t("upstream.title", "Upstream changes")}</DialogTitle>
					<DialogDescription>
						{t(
							"upstream.scope",
							"Choose which flows, pages and widgets to merge from the original project. Events, files, data and settings stay unchanged.",
						)}
					</DialogDescription>
				</DialogHeader>
				<DialogBody className="space-y-3 text-sm">
					{merge.isPending && (
						<output className="flex items-center gap-2 py-4">
							<Loader2Icon aria-hidden className="size-4 animate-spin" />
							{busy
								? t("upstream.saving", "Saving changes…")
								: t("upstream.checking", "Comparing projects…")}
						</output>
					)}
					{merge.isError && (
						<div className="space-y-2">
							<p role="alert" className="wrap-anywhere text-destructive">
								{apiErrorMessage(
									merge.error,
									getErrorMessage(
										merge.error,
										t(
											"upstream.failed",
											"Could not reach the original project.",
										),
									),
								)}
							</p>
							{applying && (
								<p className="text-muted-foreground">
									{t(
										"upstream.verify",
										"Check your fork before trying again. Some changes may already be saved.",
									)}
								</p>
							)}
						</div>
					)}
					{review && (
						<>
							{!review.has_base && (
								<p className="rounded-md bg-muted p-3">
									{t(
										"upstream.noBase",
										"This fork has no saved comparison. Start tracking the original from today to check for future changes. Existing items stay as they are. Adding a missing item could bring back something you deleted.",
									)}
								</p>
							)}
							{review.items.length === 0 && review.has_base && (
								<output>
									{t("upstream.current", "No upstream changes to merge.")}
								</output>
							)}
							{review.items.some((item) => !canMerge(item)) && (
								<p className="text-muted-foreground">
									{t(
										"upstream.skipped",
										"Items without a checkbox stay as they are in your fork.",
									)}
								</p>
							)}
							{review.items.length > 0 && (
								<ul className="divide-y overflow-hidden rounded-lg border">
									{review.items.map((item) => (
										<li key={item.key}>
											<UpstreamItem
												item={item}
												selected={selected.has(item.key)}
												onSelect={(checked) => select(item.key, checked)}
											/>
										</li>
									))}
								</ul>
							)}
						</>
					)}
					{merge.isSuccess && applying && (
						<output className="flex items-center gap-2">
							<CheckCircle2Icon
								aria-hidden
								className="size-4 shrink-0 text-primary"
							/>
							{merge.variables.selected?.length
								? t("upstream.merged", "Merged {{count}} changes.", {
										count: merge.data.applied,
									})
								: t(
										"upstream.tracked",
										"Tracking started. Your fork’s contents are unchanged.",
									)}
						</output>
					)}
				</DialogBody>
				<DialogFooter>
					<DialogClose asChild>
						<Button type="button" variant="outline" disabled={busy}>
							{t("close", "Close")}
						</Button>
					</DialogClose>
					{merge.isError && (
						<Button type="button" onClick={check}>
							{t("upstream.checkAgain", "Check again")}
						</Button>
					)}
					{review && (available || tracking) && (
						<Button
							type="button"
							disabled={!tracking && !selected.size}
							onClick={() =>
								merge.mutate({
									revision: review.revision,
									selected: [...selected],
								})
							}
						>
							{tracking
								? t("upstream.track", "Start tracking")
								: t("upstream.merge", "Merge selected ({{count}})", {
										count: selected.size,
									})}
						</Button>
					)}
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
