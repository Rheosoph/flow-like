"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery } from "@tanstack/react-query";
import { X } from "lucide-react";
import type { ReactNode } from "react";
import { useInvoke } from "../../../../hooks/use-invoke";
import type { IBoard } from "../../../../lib";
import { useBackend } from "../../../../state/backend-state";
import type { IPage } from "../../../../state/backend-state/page-state";
import { AdminBoardPreview } from "../../../flow/admin-board-preview";
import { Button } from "../../../ui/button";
import { Dialog, DialogContent, DialogTitle } from "../../../ui/dialog";
import { AdminPagePreview } from "../admin-app-request-detail";
import { useGovProjectFindings } from "./api";

export type ReviewPreviewTarget =
	| { type: "board"; boardId: string; name: string }
	| { type: "page"; pageId: string; boardId: string | null; name: string };

function contentPath(appId: string, target: ReviewPreviewTarget) {
	const base = `admin/publication/apps/${encodeURIComponent(appId)}`;
	if (target.type === "board")
		return `${base}/board/${encodeURIComponent(target.boardId)}`;
	const query = target.boardId
		? `?boardId=${encodeURIComponent(target.boardId)}`
		: "";
	return `${base}/page/${encodeURIComponent(target.pageId)}${query}`;
}

function useReviewContent<T>(
	appId: string,
	target: ReviewPreviewTarget | null,
	type: ReviewPreviewTarget["type"],
) {
	const backend = useBackend();
	const profile = useInvoke(
		backend.userState.getProfile,
		backend.userState,
		[],
	);
	const active = target?.type === type ? target : null;
	return useQuery<T>({
		queryKey:
			active?.type === "page"
				? [
						"admin",
						"publication",
						"page",
						appId,
						active.pageId,
						active.boardId ?? undefined,
					]
				: ["admin", "publication", "board", appId, active?.boardId],
		queryFn: async () => {
			if (!profile.data || !active) throw new Error("Not ready");
			return backend.apiState.get<T>(profile.data, contentPath(appId, active));
		},
		enabled: !!profile.data && !!active,
	});
}

function CenteredNote({ children }: { children: ReactNode }) {
	return (
		<div className="flex h-full items-center justify-center p-6 text-sm text-muted-foreground">
			{children}
		</div>
	);
}

/** Full-screen read-only view of one board or page of the app under review. */
export function ReviewContentPreview({
	appId,
	target,
	onClose,
}: {
	appId: string;
	target: ReviewPreviewTarget | null;
	onClose: () => void;
}) {
	const { t } = useTranslation("admin");
	const board = useReviewContent<IBoard>(appId, target, "board");
	const page = useReviewContent<IPage>(appId, target, "page");
	const findings = useGovProjectFindings(
		target?.type === "board" ? appId : null,
	);
	const assessment =
		target?.type === "board"
			? findings.data?.boards.find(
					(candidate) => candidate.boardId === target.boardId,
				)?.assessment
			: undefined;

	const body = (() => {
		if (!target) return null;
		if (target.type === "page") {
			if (page.isPending)
				return (
					<CenteredNote>{t("loadingPage", "Loading page...")}</CenteredNote>
				);
			if (page.isError)
				return (
					<CenteredNote>
						{page.error.message ||
							t("govReviewsPreviewFailed", "This could not be loaded.")}
					</CenteredNote>
				);
			return page.data ? (
				<AdminPagePreview page={page.data} appId={appId} />
			) : (
				<CenteredNote>{t("pageNotFound", "Page not found.")}</CenteredNote>
			);
		}
		if (board.isPending)
			return (
				<CenteredNote>{t("loadingBoard", "Loading board...")}</CenteredNote>
			);
		if (board.isError)
			return (
				<CenteredNote>
					{board.error.message ||
						t("govReviewsPreviewFailed", "This could not be loaded.")}
				</CenteredNote>
			);
		return board.data ? (
			<AdminBoardPreview board={board.data} assessment={assessment} />
		) : (
			<CenteredNote>{t("boardNotFound", "Board not found.")}</CenteredNote>
		);
	})();

	return (
		<Dialog
			open={!!target}
			onOpenChange={(open) => {
				if (!open) onClose();
			}}
		>
			<DialogContent
				showCloseButton={false}
				aria-describedby={undefined}
				className="!fixed !inset-0 !left-0 !top-0 !h-[100dvh] !max-h-[100dvh] !w-[100vw] !max-w-none !translate-x-0 !translate-y-0 !gap-0 !rounded-none !border-0 !p-0 shadow-none"
			>
				<div className="flex shrink-0 items-center justify-between border-b px-4 py-2">
					<DialogTitle className="text-sm font-semibold">
						{target?.type === "page"
							? t("govReviewsPreviewPage", "Page: {{name}}", {
									name: target.name,
								})
							: t("govReviewsPreviewBoard", "Board: {{name}}", {
									name: target?.name ?? "",
								})}
					</DialogTitle>
					<Button
						variant="ghost"
						size="sm"
						onClick={onClose}
						className="h-7 w-7 p-0"
						aria-label={t("govReviewsPreviewClose", "Close preview")}
					>
						<X className="size-4" />
					</Button>
				</div>
				<div className="min-h-0 flex-1">{body}</div>
			</DialogContent>
		</Dialog>
	);
}
