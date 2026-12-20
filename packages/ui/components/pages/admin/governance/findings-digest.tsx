"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
import { useMemo } from "react";
import { openFindings } from "../../../../lib/board-assessment";
import { useGovProjectFindings } from "./api";
import { useFindingsCopy } from "./findings-copy";
import {
	FindingSeverityChip,
	GradeChip,
	useCountsText,
} from "./findings-parts";
import { govHref } from "./links";
import type { GovFindingBoard } from "./types";

const DIGEST_FINDINGS = 3;

/** One board's grade, counts and worst open findings, for pages outside Governance. */
export function BoardFindingsDigest({
	appId,
	board,
}: {
	appId: string;
	board: GovFindingBoard;
}) {
	const { t } = useTranslation("admin");
	const copy = useFindingsCopy();
	const countsText = useCountsText();
	const { assessment } = board;
	const open = useMemo(() => openFindings(assessment), [assessment]);
	const hidden = open.length - DIGEST_FINDINGS;
	const summary = [
		countsText(assessment.counts),
		assessment.counts.accepted > 0
			? t("govFindingCountAccepted", "{{count}} accepted", {
					count: assessment.counts.accepted,
				})
			: null,
	]
		.filter(Boolean)
		.join(" · ");
	return (
		<div className="flex flex-col gap-2">
			<div className="flex items-center gap-2">
				<GradeChip grade={assessment.grade} />
				<span className="text-xs text-muted-foreground">{summary}</span>
			</div>
			{open.length > 0 ? (
				<ul className="flex flex-col gap-1.5">
					{open.slice(0, DIGEST_FINDINGS).map((finding) => {
						const node = finding.node?.friendlyName || finding.node?.nodeName;
						return (
							<li
								key={finding.fingerprint}
								className="flex items-start gap-2 text-sm"
							>
								<FindingSeverityChip severity={finding.severity} />
								<span className="min-w-0 pt-0.5">
									{copy.title(finding.rule)}
									{node ? (
										<span className="text-muted-foreground"> · {node}</span>
									) : null}
								</span>
							</li>
						);
					})}
				</ul>
			) : null}
			<Link
				href={govHref.boardChecks(appId, board.boardId)}
				className="text-xs font-medium text-primary hover:underline"
			>
				{hidden > 0
					? t("govFindingSeeMore", "See {{n}} more in board checks", {
							n: hidden,
						})
					: t("govFindingSeeChecks", "See board checks")}
			</Link>
		</div>
	);
}

/** The project's boards with their findings, keyed by board id. */
export function useBoardFindingsById(appId: string | null | undefined) {
	const findings = useGovProjectFindings(appId ?? null);
	const byId = useMemo(
		() =>
			new Map(
				(findings.data?.boards ?? []).map((board) => [board.boardId, board]),
			),
		[findings.data?.boards],
	);
	return { query: findings, byId };
}
