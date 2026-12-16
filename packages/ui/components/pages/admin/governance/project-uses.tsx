"use client";

import { useTranslation } from "@flow-like/locales";
import Link from "next/link";
import { useCallback } from "react";
import { cn } from "../../../../lib/utils";
import { RelativeTime } from "../../../ui/relative-time";
import { TableCell, TableRow } from "../../../ui/table";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../../ui/tooltip";
import { formatCompactCount, formatCost } from "../admin-usage-shared";
import { ApprovalChip, type GovTone, StatusChip } from "./chips";
import { GradeChip, openCount, useCountsText } from "./findings-parts";
import { govHref } from "./links";
import { useMaySeeLabel } from "./models-editor";
import {
	EmptyNote,
	ProjectTable,
	SectionCard,
	TD_CLASS,
	TD_NUM_CLASS,
} from "./project-shared";
import type {
	GovBoard,
	GovCapabilities,
	GovDataSource,
	GovPackage,
	GovProjectModel,
	GovUses,
} from "./types";

function ModelRow({ model }: { model: GovProjectModel }) {
	const { t } = useTranslation("admin");
	const maySee = useMaySeeLabel();
	const key = `${model.provider ?? "unknown"}/${model.modelId}`;
	return (
		<TableRow>
			<TableCell className={TD_CLASS}>
				<div className="flex flex-wrap items-center gap-2">
					<Link
						href={govHref.models(key)}
						className="font-medium hover:underline"
					>
						{model.modelId}
					</Link>
					{model.driftFlagged ? (
						<Tooltip>
							<TooltipTrigger asChild>
								<button
									type="button"
									className="rounded-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
								>
									<StatusChip tone="action">
										{t("govModelChanged", "changed")}
									</StatusChip>
								</button>
							</TooltipTrigger>
							<TooltipContent>
								{t(
									"govModelChangedHint",
									"The model changed since it was approved.",
								)}
							</TooltipContent>
						</Tooltip>
					) : null}
				</div>
				{model.provider ? (
					<div className="mt-0.5 text-xs text-muted-foreground">
						{model.provider}
					</div>
				) : null}
			</TableCell>
			<TableCell className={cn(TD_CLASS, "whitespace-normal")}>
				<div>{model.source ?? "—"}</div>
				{model.dynamicSelector ? (
					<div className="mt-0.5 text-xs text-muted-foreground">
						{t("govPickedAtRunTime", "picked at run time")}
					</div>
				) : null}
			</TableCell>
			<TableCell className={TD_CLASS}>
				<ApprovalChip approval={model.approval} />
			</TableCell>
			<TableCell className={cn(TD_CLASS, "whitespace-normal")}>
				{maySee(model)}
			</TableCell>
			<TableCell className={TD_NUM_CLASS}>
				{formatCompactCount(model.calls30d)}
			</TableCell>
			<TableCell className={TD_NUM_CLASS}>
				{formatCost(model.spend30dMicros)}
			</TableCell>
		</TableRow>
	);
}

function ModelsSection({ models }: { models: GovProjectModel[] }) {
	const { t } = useTranslation("admin");
	return (
		<SectionCard
			id="gov-uses-models"
			title={t("govUsesModels", "Models")}
			note={t("govUsesModelsNote", "from the boards and from real runs")}
		>
			{models.length === 0 ? (
				<EmptyNote>
					{t(
						"govUsesModelsEmpty",
						"No AI model found in the boards or in recent runs.",
					)}
				</EmptyNote>
			) : (
				<ProjectTable
					minWidth="min-w-[760px]"
					columns={[
						{ key: "model", label: t("govColModel", "Model") },
						{ key: "source", label: t("govColUsedIn", "Used in") },
						{ key: "approval", label: t("govColApproval", "Approval") },
						{ key: "data", label: t("govColMaySee", "May see") },
						{
							key: "calls",
							label: t("govColCalls30d", "Calls · 30 d"),
							numeric: true,
						},
						{
							key: "spend",
							label: t("govColSpend", "Spend · 30 d"),
							numeric: true,
						},
					]}
				>
					{models.map((model) => (
						<ModelRow
							key={`${model.provider ?? ""}/${model.modelId}`}
							model={model}
						/>
					))}
				</ProjectTable>
			)}
		</SectionCard>
	);
}

function BoardRow({ appId, board }: { appId: string; board: GovBoard }) {
	const { t } = useTranslation("admin");
	const countsText = useCountsText();
	return (
		<TableRow>
			<TableCell className={TD_CLASS}>
				<Link
					href={govHref.boardChecks(appId, board.boardId)}
					className="font-medium hover:underline"
				>
					{board.name ?? t("govUnnamedBoard", "Unnamed board")}
				</Link>
			</TableCell>
			<TableCell className={TD_CLASS}>
				<GradeChip grade={board.grade} />
			</TableCell>
			<TableCell
				className={cn(
					TD_CLASS,
					openCount(board.counts) === 0 && "text-muted-foreground",
				)}
			>
				{countsText(board.counts)}
			</TableCell>
			<TableCell className={TD_NUM_CLASS}>{board.counts.accepted}</TableCell>
		</TableRow>
	);
}

function BoardsSection({
	appId,
	boards,
}: {
	appId: string;
	boards: GovBoard[];
}) {
	const { t } = useTranslation("admin");
	return (
		<SectionCard
			id="gov-uses-boards"
			title={t("govUsesBoards", "Boards")}
			note={t(
				"govUsesBoardsGraded",
				"graded by their open findings · open a board to see them",
			)}
		>
			{boards.length === 0 ? (
				<EmptyNote>
					{t("govFindingsNoBoards", "This project has no boards yet.")}
				</EmptyNote>
			) : (
				<ProjectTable
					minWidth="min-w-[560px]"
					columns={[
						{ key: "board", label: t("govColBoard", "Board") },
						{ key: "grade", label: t("govColGrade", "Grade") },
						{ key: "open", label: t("govColOpenFindings", "Open findings") },
						{
							key: "accepted",
							label: t("govColAccepted", "Accepted"),
							numeric: true,
						},
					]}
				>
					{boards.map((board) => (
						<BoardRow key={board.boardId} appId={appId} board={board} />
					))}
				</ProjectTable>
			)}
		</SectionCard>
	);
}

function checkTone(status: string | null): GovTone {
	const value = (status ?? "").toLowerCase();
	if (
		["ok", "success", "succeeded", "healthy", "passed", "connected"].includes(
			value,
		)
	)
		return "ok";
	if (
		["error", "failed", "failure", "unhealthy", "unreachable"].includes(value)
	)
		return "blocking";
	if (value.length > 0) return "action";
	return "muted";
}

function DataSourceRow({ source }: { source: GovDataSource }) {
	const { t } = useTranslation("admin");
	return (
		<TableRow>
			<TableCell className={cn(TD_CLASS, "font-medium")}>
				{source.name}
			</TableCell>
			<TableCell className={TD_CLASS}>{source.driver}</TableCell>
			<TableCell className={TD_CLASS}>
				<div className="flex flex-wrap items-center gap-2">
					<StatusChip tone={checkTone(source.lastCheckStatus)}>
						{source.lastCheckStatus ?? t("govNeverChecked", "Never checked")}
					</StatusChip>
					{source.lastCheckedAt ? (
						<RelativeTime
							value={source.lastCheckedAt}
							className="text-xs text-muted-foreground"
						/>
					) : null}
				</div>
			</TableCell>
		</TableRow>
	);
}

function DataSourcesSection({ sources }: { sources: GovDataSource[] }) {
	const { t } = useTranslation("admin");
	return (
		<SectionCard
			id="gov-uses-sources"
			title={t("govUsesSources", "Data sources")}
		>
			{sources.length === 0 ? (
				<EmptyNote>
					{t(
						"govUsesSourcesEmpty",
						"No data source is connected to this project.",
					)}
				</EmptyNote>
			) : (
				<ProjectTable
					minWidth="min-w-[520px]"
					columns={[
						{ key: "name", label: t("govColName", "Name") },
						{ key: "driver", label: t("govColDriver", "Driver") },
						{ key: "check", label: t("govColLastCheck", "Last check") },
					]}
				>
					{sources.map((source) => (
						<DataSourceRow key={source.id} source={source} />
					))}
				</ProjectTable>
			)}
		</SectionCard>
	);
}

function PackageRow({ pkg }: { pkg: GovPackage }) {
	const { t } = useTranslation("admin");
	return (
		<TableRow>
			<TableCell className={TD_CLASS}>
				<div className="font-medium">{pkg.name ?? pkg.packageId}</div>
				{pkg.name ? (
					<div className="mt-0.5 text-xs text-muted-foreground">
						{pkg.packageId}
					</div>
				) : null}
			</TableCell>
			<TableCell className={cn(TD_CLASS, "tabular-nums")}>
				{pkg.autoUpdate
					? t("govPackageVersionAuto", "{{version}} · auto-update", {
							version: pkg.version,
						})
					: pkg.version}
			</TableCell>
			<TableCell className={TD_CLASS}>
				{pkg.stale ? (
					<StatusChip tone="action">
						{t("govPackageStale", "Out of date")}
					</StatusChip>
				) : (
					<StatusChip tone="muted">
						{t("govPackageCurrent", "Up to date")}
					</StatusChip>
				)}
			</TableCell>
		</TableRow>
	);
}

function PackagesSection({ packages }: { packages: GovPackage[] }) {
	const { t } = useTranslation("admin");
	return (
		<SectionCard
			id="gov-uses-packages"
			title={t("govUsesPackages", "Packages")}
		>
			{packages.length === 0 ? (
				<EmptyNote>
					{t("govUsesPackagesEmpty", "This project uses no packages.")}
				</EmptyNote>
			) : (
				<ProjectTable
					minWidth="min-w-[520px]"
					columns={[
						{ key: "package", label: t("govColPackage", "Package") },
						{ key: "version", label: t("govColVersion", "Version") },
						{ key: "state", label: t("govColState", "State") },
					]}
				>
					{packages.map((pkg) => (
						<PackageRow key={pkg.packageId} pkg={pkg} />
					))}
				</ProjectTable>
			)}
		</SectionCard>
	);
}

function useCapabilityLabels() {
	const { t } = useTranslation("admin");
	return useCallback(
		(capabilities: GovCapabilities) =>
			(
				[
					["chatbot", t("govCapChatbot", "Chatbot")],
					["genai", t("govCapGenai", "Generates content")],
					[
						"emotionBiometric",
						t("govCapEmotion", "Emotion or biometric analysis"),
					],
					["biometricId", t("govCapBiometricId", "Biometric identification")],
					["webScraping", t("govCapWebScraping", "Web scraping")],
					["externalNetwork", t("govCapExternalNetwork", "External network")],
					[
						"externalStorageWrite",
						t("govCapExternalStorage", "Writes to outside storage"),
					],
				] as const
			)
				.filter(([key]) => capabilities[key])
				.map(([key, label]) => ({ key, label })),
		[t],
	);
}

function CapabilitiesSection({
	capabilities,
	personalData,
}: {
	capabilities: GovCapabilities | null;
	personalData: boolean | null;
}) {
	const { t } = useTranslation("admin");
	const labels = useCapabilityLabels();
	const active = capabilities ? labels(capabilities) : [];
	const personal =
		personalData === true
			? t("govYes", "Yes")
			: personalData === false
				? t("govNo", "No")
				: t("govUnknown", "Unknown");
	return (
		<SectionCard
			id="gov-uses-capabilities"
			title={t("govUsesCapabilities", "Capabilities")}
			note={t("govUsesCapabilitiesNote", "found in the boards")}
		>
			<div className="flex flex-col gap-3 border-t border-border/60 px-5 py-4">
				{capabilities === null ? (
					<p className="text-sm text-muted-foreground">
						{t("govCapNotAnalysed", "The boards haven’t been analysed yet.")}
					</p>
				) : active.length === 0 ? (
					<p className="text-sm text-muted-foreground">
						{t("govCapNone", "None of the tracked capabilities was found.")}
					</p>
				) : (
					<ul className="flex flex-wrap gap-2">
						{active.map((capability) => (
							<li key={capability.key}>
								<StatusChip tone="muted">{capability.label}</StatusChip>
							</li>
						))}
					</ul>
				)}
				<p className="text-sm">
					<span className="text-muted-foreground">
						{t("govFactPersonalData", "Personal data")}
					</span>{" "}
					<span
						className={cn(
							"font-medium",
							personalData === true && "text-warning",
						)}
					>
						{personal}
					</span>
				</p>
			</div>
		</SectionCard>
	);
}

export function ProjectUsesTab({
	appId,
	uses,
}: {
	appId: string;
	uses: GovUses;
}) {
	return (
		<div className="flex flex-col gap-6">
			<ModelsSection models={uses.models} />
			<BoardsSection appId={appId} boards={uses.boards} />
			<DataSourcesSection sources={uses.dataSources} />
			<PackagesSection packages={uses.packages} />
			<CapabilitiesSection
				capabilities={uses.capabilities}
				personalData={uses.personalData}
			/>
		</div>
	);
}
