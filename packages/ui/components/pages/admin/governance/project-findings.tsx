"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
import { useSearchParams } from "next/navigation";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import {
	ASSESSMENT_DIMENSIONS,
	type IAcceptanceKind,
	type IAssessmentDimension,
	type IAssessmentFinding,
	type IAssessmentGrade,
	gradeRank,
	openFindings,
} from "../../../../lib/board-assessment";
import { cn } from "../../../../lib/utils";
import {
	AlertDialog,
	AlertDialogAction,
	AlertDialogCancel,
	AlertDialogContent,
	AlertDialogDescription,
	AlertDialogFooter,
	AlertDialogHeader,
	AlertDialogTitle,
	AlertDialogTrigger,
} from "../../../ui/alert-dialog";
import { Button } from "../../../ui/button";
import { Skeleton } from "../../../ui/skeleton";
import { QueryErrorState } from "../admin-usage-shared";
import { useGovProjectFindings, useGovRevokeAcceptance } from "./api";
import { StatusChip } from "./chips";
import {
	type AcceptanceTarget,
	FindingAcceptanceDialog,
} from "./finding-acceptance-dialog";
import { useFindingsCopy } from "./findings-copy";
import {
	FindingSeverityChip,
	GradeChip,
	useCanDecide,
	useCountsText,
} from "./findings-parts";
import { GOV_BOARD_PARAM, govHref } from "./links";
import { EmptyNote, formatDate } from "./project-shared";
import { GovCard } from "./shell";
import type { GovFindingAcceptance, GovFindingBoard } from "./types";

type OnAct = (finding: IAssessmentFinding, kind: IAcceptanceKind) => void;

interface AcceptedEntry {
	key: string;
	acceptance: GovFindingAcceptance | null;
	finding: IAssessmentFinding | null;
	kind: IAcceptanceKind;
	rule: string;
}

function boardElementId(boardId: string) {
	return `gov-board-${boardId}`;
}

function byWorstGrade(a: GovFindingBoard, b: GovFindingBoard) {
	return (
		gradeRank(b.assessment.grade) - gradeRank(a.assessment.grade) ||
		(a.name ?? "").localeCompare(b.name ?? "")
	);
}

/** Every active acceptance of the board, plus accepted findings the list doesn't cover. */
function acceptedEntries(
	board: GovFindingBoard,
	acceptances: GovFindingAcceptance[],
): AcceptedEntry[] {
	const findings = board.assessment.findings;
	const fromRecords = acceptances.map((acceptance) => ({
		key: acceptance.id,
		acceptance,
		finding:
			findings.find(
				(finding) => finding.fingerprint === acceptance.fingerprint,
			) ?? null,
		kind: acceptance.kind,
		rule: acceptance.rule,
	}));
	const recorded = new Set(acceptances.map((a) => a.fingerprint));
	const unrecorded = findings
		.filter((finding) => finding.accepted && !recorded.has(finding.fingerprint))
		.map((finding) => ({
			key: finding.fingerprint,
			acceptance: null,
			finding,
			kind: finding.accepted as IAcceptanceKind,
			rule: finding.rule,
		}));
	return [...fromRecords, ...unrecorded];
}

export function ProjectFindingsTab({ appId }: { appId: string }) {
	const { t } = useTranslation("admin");
	const findings = useGovProjectFindings(appId);
	const canDecide = useCanDecide();
	const [target, setTarget] = useState<AcceptanceTarget | null>(null);
	const focus = useSearchParams().get(GOV_BOARD_PARAM);
	const scrolled = useRef(false);

	const boards = useMemo(
		() => [...(findings.data?.boards ?? [])].sort(byWorstGrade),
		[findings.data?.boards],
	);
	const acceptancesByBoard = useMemo(() => {
		const map = new Map<string, GovFindingAcceptance[]>();
		for (const acceptance of findings.data?.acceptances ?? []) {
			const list = map.get(acceptance.boardId);
			if (list) list.push(acceptance);
			else map.set(acceptance.boardId, [acceptance]);
		}
		return map;
	}, [findings.data?.acceptances]);

	useEffect(() => {
		if (!focus || scrolled.current || boards.length === 0) return;
		const element = document.getElementById(boardElementId(focus));
		if (!element) return;
		scrolled.current = true;
		element.scrollIntoView({ block: "start" });
	}, [focus, boards]);

	if (findings.isError && !findings.data)
		return (
			<QueryErrorState
				message={t(
					"govFindingsLoadError",
					"The board checks couldn’t be loaded.",
				)}
				onRetry={() => void findings.refetch()}
				retrying={findings.isFetching}
			/>
		);
	if (!findings.data) return <FindingsSkeleton />;

	return (
		<div className="flex flex-col gap-6">
			<p className="text-sm text-muted-foreground">
				{t(
					"govFindingsIntro",
					"Each board is graded by its open findings. Accepted risks and false positives don’t count.",
				)}{" "}
				<Link
					href={govHref.policies()}
					className="font-medium text-primary hover:underline"
				>
					{t("govFindingsPolicyLink", "Change the checks in Policies")}
				</Link>
			</p>
			{boards.length === 0 ? (
				<GovCard className="px-5 py-4 text-sm text-muted-foreground">
					{t("govFindingsNoBoards", "This project has no boards yet.")}
				</GovCard>
			) : (
				boards.map((board) => (
					<BoardFindings
						key={board.boardId}
						appId={appId}
						board={board}
						acceptances={acceptancesByBoard.get(board.boardId) ?? []}
						canDecide={canDecide}
						focused={board.boardId === focus}
						onAct={(finding, kind) =>
							setTarget({
								boardId: board.boardId,
								boardName: board.name ?? t("govUnnamedBoard", "Unnamed board"),
								finding,
								kind,
							})
						}
					/>
				))
			)}
			<FindingAcceptanceDialog
				appId={appId}
				target={target}
				onClose={() => setTarget(null)}
			/>
		</div>
	);
}

function BoardFindings({
	appId,
	board,
	acceptances,
	canDecide,
	focused,
	onAct,
}: {
	appId: string;
	board: GovFindingBoard;
	acceptances: GovFindingAcceptance[];
	canDecide: boolean;
	focused: boolean;
	onAct: OnAct;
}) {
	const { t } = useTranslation("admin");
	const headingId = useId();
	const countsText = useCountsText();
	const { assessment } = board;
	const open = useMemo(() => openFindings(assessment), [assessment]);
	const accepted = useMemo(
		() => acceptedEntries(board, acceptances),
		[board, acceptances],
	);
	return (
		<GovCard
			id={boardElementId(board.boardId)}
			aria-labelledby={headingId}
			className={cn(
				"scroll-mt-4 overflow-hidden",
				focused && "ring-2 ring-primary/40",
			)}
		>
			<div className="flex flex-wrap items-center gap-x-3 gap-y-1.5 px-5 pb-3 pt-4">
				<GradeChip grade={assessment.grade} />
				<h2 id={headingId} className="text-[15px] font-semibold">
					{board.name ?? t("govUnnamedBoard", "Unnamed board")}
				</h2>
				<span className="text-xs text-muted-foreground">
					{countsText(assessment.counts)}
				</span>
			</div>
			<DimensionGrades grades={assessment.grades} />
			{open.length === 0 ? (
				<EmptyNote>
					{t("govFindingsAllPass", "No open findings. Every check passes.")}
				</EmptyNote>
			) : (
				<ul aria-label={t("govFindingsOpen", "Open findings")}>
					{open.map((finding) => (
						<FindingRow
							key={finding.fingerprint}
							finding={finding}
							canDecide={canDecide}
							onAct={onAct}
						/>
					))}
				</ul>
			)}
			{accepted.length > 0 ? (
				<div className="border-t border-border/60 bg-muted/30">
					<h3 className="px-5 pb-1 pt-3 text-xs font-medium text-muted-foreground">
						{t("govFindingsAcceptedHeading", "Accepted")}
					</h3>
					<ul>
						{accepted.map((entry) => (
							<AcceptedRow
								key={entry.key}
								appId={appId}
								entry={entry}
								canDecide={canDecide}
							/>
						))}
					</ul>
				</div>
			) : null}
		</GovCard>
	);
}

function DimensionGrades({
	grades,
}: {
	grades: Record<IAssessmentDimension, IAssessmentGrade>;
}) {
	const copy = useFindingsCopy();
	return (
		<dl className="flex flex-wrap gap-2 px-5 pb-3">
			{ASSESSMENT_DIMENSIONS.map((dimension) => (
				<div
					key={dimension}
					className="flex items-center gap-2 rounded-lg border bg-background py-1 pl-2.5 pr-1"
				>
					<dt className="text-xs text-muted-foreground">
						{copy.dimension(dimension)}
					</dt>
					<dd>
						<GradeChip grade={grades[dimension] ?? "A"} />
					</dd>
				</div>
			))}
		</dl>
	);
}

function FindingFacts({ finding }: { finding: IAssessmentFinding }) {
	const { t } = useTranslation("admin");
	const copy = useFindingsCopy();
	const sources = [
		...new Set((finding.sources ?? []).map((item) => copy.source(item.source))),
	];
	const node = finding.node?.friendlyName || finding.node?.nodeName;
	const facts = [
		copy.dimension(finding.dimension),
		node ? t("govFindingAtNode", "at “{{node}}”", { node }) : null,
		sources.length > 0
			? t("govFindingDataFrom", "data from {{sources}}", {
					sources: sources.join(", "),
				})
			: null,
	].filter((fact): fact is string => !!fact);
	return (
		<p className="mt-1 text-xs text-muted-foreground">{facts.join(" · ")}</p>
	);
}

function FindingRow({
	finding,
	canDecide,
	onAct,
}: {
	finding: IAssessmentFinding;
	canDecide: boolean;
	onAct: OnAct;
}) {
	const { t } = useTranslation("admin");
	const copy = useFindingsCopy();
	const text = copy.finding(finding);
	return (
		<li className="flex flex-wrap items-start gap-3 border-t border-border/60 px-5 py-3">
			<FindingSeverityChip severity={finding.severity} />
			<div className="min-w-0 flex-[1_1_320px]">
				<p className="text-sm font-medium">{text.title}</p>
				{text.explanation ? (
					<p className="mt-0.5 text-sm leading-relaxed text-muted-foreground">
						{text.explanation}
					</p>
				) : null}
				<FindingFacts finding={finding} />
			</div>
			{canDecide ? (
				<div className="flex flex-wrap items-center gap-2">
					<Button
						type="button"
						variant="outline"
						size="sm"
						onClick={() => onAct(finding, "accepted_risk")}
					>
						{t("govFindingAcceptRisk", "Accept risk")}
					</Button>
					<Button
						type="button"
						variant="ghost"
						size="sm"
						onClick={() => onAct(finding, "false_positive")}
					>
						{t("govFindingMarkFalsePositive", "Mark as false positive")}
					</Button>
				</div>
			) : null}
		</li>
	);
}

function AcceptedRow({
	appId,
	entry,
	canDecide,
}: {
	appId: string;
	entry: AcceptedEntry;
	canDecide: boolean;
}) {
	const { t } = useTranslation("admin");
	const copy = useFindingsCopy();
	const { acceptance, finding } = entry;
	const text = finding
		? copy.finding(finding)
		: { title: copy.title(entry.rule), explanation: "" };
	const record = acceptance
		? [
				acceptance.acceptedByName
					? t("govRequestedBy", "by {{name}}", {
							name: acceptance.acceptedByName,
						})
					: null,
				formatDate(acceptance.createdAt),
				acceptance.expiresAt
					? t("govFindingUntil", "until {{date}}", {
							date: formatDate(acceptance.expiresAt),
						})
					: t("govFindingNoEnd", "no end date"),
			]
				.filter(Boolean)
				.join(" · ")
		: "";
	return (
		<li className="flex flex-wrap items-start gap-3 border-t border-border/60 px-5 py-3 first:border-t-0">
			<StatusChip
				tone={entry.kind === "false_positive" ? "platform" : "muted"}
				className="shrink-0"
			>
				{copy.kind(entry.kind)}
			</StatusChip>
			<div className="min-w-0 flex-[1_1_320px]">
				<p className="text-sm font-medium">{text.title}</p>
				{acceptance?.reason ? (
					<p className="mt-0.5 whitespace-pre-line text-sm leading-relaxed">
						{acceptance.reason}
					</p>
				) : null}
				{record ? (
					<p className="mt-1 text-xs text-muted-foreground">{record}</p>
				) : null}
				{finding ? null : (
					<p className="mt-1 text-xs text-muted-foreground">
						{t("govFindingGone", "No longer found on this board.")}
					</p>
				)}
			</div>
			{canDecide && acceptance ? (
				<RevokeAcceptance
					appId={appId}
					acceptanceId={acceptance.id}
					title={text.title}
				/>
			) : null}
		</li>
	);
}

function RevokeAcceptance({
	appId,
	acceptanceId,
	title,
}: {
	appId: string;
	acceptanceId: string;
	title: string;
}) {
	const { t } = useTranslation("admin");
	const revoke = useGovRevokeAcceptance(appId);
	return (
		<AlertDialog>
			<AlertDialogTrigger asChild>
				<Button
					type="button"
					variant="outline"
					size="sm"
					disabled={revoke.isPending}
				>
					{revoke.isPending
						? t("govReviewsSaving", "Saving…")
						: t("govFindingRevoke", "Revoke")}
				</Button>
			</AlertDialogTrigger>
			<AlertDialogContent>
				<AlertDialogHeader>
					<AlertDialogTitle>
						{t("govFindingRevokeTitle", "Revoke this decision?")}
					</AlertDialogTitle>
					<AlertDialogDescription>
						{t(
							"govFindingRevokeHint",
							"“{{finding}}” counts toward the board’s grade again.",
							{ finding: title },
						)}
					</AlertDialogDescription>
				</AlertDialogHeader>
				<AlertDialogFooter>
					<AlertDialogCancel>{t("cancel", "Cancel")}</AlertDialogCancel>
					<AlertDialogAction
						onClick={() =>
							revoke.mutate(acceptanceId, {
								onError: (error) =>
									toast.error(
										error.message ||
											t(
												"govFindingRevokeFailed",
												"The decision couldn’t be revoked. Try again.",
											),
									),
							})
						}
					>
						{t("govFindingRevoke", "Revoke")}
					</AlertDialogAction>
				</AlertDialogFooter>
			</AlertDialogContent>
		</AlertDialog>
	);
}

function FindingsSkeleton() {
	const { t } = useTranslation("admin");
	return (
		<div
			aria-busy="true"
			aria-label={t("govFindingsLoading", "Loading board checks")}
			className="flex flex-col gap-6"
		>
			<Skeleton className="h-5 w-96 max-w-full" />
			<Skeleton className="h-48 w-full rounded-xl" />
			<Skeleton className="h-32 w-full rounded-xl" />
		</div>
	);
}
