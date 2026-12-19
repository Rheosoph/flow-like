"use client";

import { useTranslation } from "@flow-like/locales";
import {
	BanIcon,
	CheckCircle2Icon,
	CircleXIcon,
	CloudIcon,
	CornerRightUpIcon,
	EllipsisVerticalIcon,
	FlameIcon,
	FlaskConicalIcon,
	HardDriveIcon,
	Loader2Icon,
	LogsIcon,
	RefreshCcwIcon,
	ScrollIcon,
	TriangleAlertIcon,
} from "lucide-react";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { toast } from "sonner";
import { useInvoke } from "../../hooks/use-invoke";
import {
	type ILog,
	ILogLevel,
	type ILogMetadata,
	type INode,
	formatDuration,
	formatRelativeTime,
} from "../../lib";
import { appDenProps } from "../../lib/bot-den/app-targets";
import { useDenResolver } from "../../lib/bot-den/targets";
import { getErrorMessage } from "../../lib/error-message";
import { logLevelFromNumber, logLevelToNumber } from "../../lib/log-level";
import { parseUint8ArrayToJson } from "../../lib/uint8";
import { cn } from "../../lib/utils";
import { useBackend } from "../../state/backend-state";
import {
	type ILogAggregationFilter,
	useLogAggregation,
} from "../../state/log-aggregation-state";
import {
	Button,
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
	EmptyState,
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../ui";
import { InstanceChip } from "./logs/instance-labels";
import { RunErrorLine } from "./run-error-message";
import { usePanelToolbarSlot } from "./shell/board-panes";

function parseVersion(
	versionStr: string,
): [number, number, number] | undefined {
	const normalized = versionStr.trim().replace(/^v/i, "");
	const delimiter = normalized.includes("-") ? "-" : ".";
	const parts = normalized.split(delimiter).map(Number);

	if (parts.length >= 3 && parts.every((part) => Number.isFinite(part))) {
		return [parts[0], parts[1], parts[2]];
	}

	return undefined;
}

function isCurrentBoardVersion(
	runVersion: string,
	version: [number, number, number],
) {
	const normalized = runVersion.trim().replace(/^v/i, "");
	return normalized === version.join("-") || normalized === version.join(".");
}

function toMicros(time: ILog["start"]) {
	return (
		time.secs_since_epoch * 1_000_000 +
		Math.floor(time.nanos_since_epoch / 1_000)
	);
}

function hasLegacyEventId(run: ILogMetadata) {
	// Older sink runs stored the Event ID in the start-node column.
	return Boolean(run.event_id && run.node_id === run.event_id);
}

function hydrateMetadataFromLogs(
	run: ILogMetadata,
	logs: ILog[],
): ILogMetadata {
	if (logs.length === 0) {
		return run;
	}
	const nodes = new Map<string, number>();
	let earliest = Number.POSITIVE_INFINITY;
	let latest = 0;

	for (const log of logs) {
		const start = toMicros(log.start);
		const end = toMicros(log.end);

		earliest = Math.min(earliest, start);
		latest = Math.max(latest, end);

		if (!log.node_id) {
			continue;
		}

		nodes.set(
			log.node_id,
			Math.max(nodes.get(log.node_id) ?? 0, logLevelToNumber(log.log_level)),
		);
	}

	return {
		...run,
		start: Number.isFinite(earliest) ? earliest : run.start,
		end: latest > 0 ? Math.max(run.end, latest) : run.end,
		nodes: Array.from(nodes.entries()),
	};
}

const FlowRunsComponent = ({
	appId,
	boardId,
	nodes,
	version,
	executeBoard,
	onVersionChange,
	onFocusNode,
	variant = "page",
}: {
	appId: string;
	boardId: string;
	nodes: {
		[key: string]: INode;
	};
	version: [number, number, number];
	executeBoard: (node: INode, payload?: object) => Promise<void>;
	onVersionChange: (version?: [number, number, number]) => void;
	onFocusNode: (nodeId: string) => void;
	/** `panel` drops the page heading and padding — the shell's panel frames it. */
	variant?: "page" | "panel";
}) => {
	const { t } = useTranslation("flow");
	const backend = useBackend();
	const {
		currentMetadata,
		setCurrentMetadata,
		currentLogs,
		setFilter,
		refetchLogs,
		loadMoreLogs,
		isLoading,
		isLoadingMore,
		hasMore,
		loadMoreFailed,
		heatmapEnabled,
		setHeatmapEnabled,
	} = useLogAggregation();
	const [localFilter, setLocalFilter] = useState<ILogAggregationFilter>({
		appId,
		boardId,
		limit: 100,
		from: (Date.now() - 5 * 60 * 1000) * 1000,
	});
	const [timeRange, setTimeRange] = useState("last_5_minutes");
	const [selectedRunId, setSelectedRunId] = useState<string>();
	const listRef = useRef<HTMLDivElement>(null);
	const loadMoreRef = useRef<HTMLDivElement>(null);
	const needsEventNames = currentLogs.some(
		(run) => !nodes[run.node_id] && hasLegacyEventId(run),
	);
	const events = useInvoke(
		backend.eventState.getEvents,
		backend.eventState,
		[appId, true],
		needsEventNames,
	);
	const eventNames = useMemo(
		() => new Map(events.data?.map((event) => [event.id, event.name])),
		[events.data],
	);
	const runName = (run: ILogMetadata) => {
		const nodeName = nodes[run.node_id]?.friendly_name;
		if (nodeName !== undefined) return nodeName;
		if (hasLegacyEventId(run)) {
			const eventName = eventNames.get(run.event_id);
			if (eventName !== undefined) return eventName;
			if (!events.isSuccess) return t("event", "Event");
		}
		return t("deletedEvent", "Deleted Event");
	};

	useEffect(() => {
		const root = listRef.current;
		const sentinel = loadMoreRef.current;
		if (
			!root ||
			!sentinel ||
			!hasMore ||
			isLoading ||
			isLoadingMore ||
			loadMoreFailed ||
			typeof IntersectionObserver === "undefined"
		)
			return;
		const observer = new IntersectionObserver(
			(entries) => {
				if (entries.some((entry) => entry.isIntersecting)) {
					void loadMoreLogs(backend);
				}
			},
			{ root, rootMargin: "200px" },
		);
		observer.observe(sentinel);
		return () => observer.disconnect();
	}, [
		backend,
		hasMore,
		isLoading,
		isLoadingMore,
		loadMoreFailed,
		loadMoreLogs,
	]);

	useEffect(() => {
		if (listRef.current) listRef.current.scrollTop = 0;
		void setFilter(backend, { ...localFilter, appId, boardId });
	}, [appId, boardId, backend, localFilter, setFilter]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: changing boards clears the pending run selection
	useEffect(() => {
		setSelectedRunId(undefined);
	}, [appId, boardId]);

	useEffect(() => {
		const now = Date.now();
		const fiveMinutesAgo = now - 5 * 60 * 1000;
		const thirtyMinutesAgo = now - 30 * 60 * 1000;
		const oneHourAgo = now - 60 * 60 * 1000;
		const fiveHoursAgo = now - 5 * 60 * 60 * 1000;
		const twentyFourHoursAgo = now - 24 * 60 * 60 * 1000;
		const thirtyDaysAgo = now - 30 * 24 * 60 * 60 * 1000;

		let from: number | undefined;
		switch (timeRange) {
			case "last_5_minutes":
				from = fiveMinutesAgo;
				break;
			case "last_30_minutes":
				from = thirtyMinutesAgo;
				break;
			case "last_1_hour":
				from = oneHourAgo;
				break;
			case "last_5_hours":
				from = fiveHoursAgo;
				break;
			case "last_24_hours":
				from = twentyFourHoursAgo;
				break;
			case "last_30_days":
				from = thirtyDaysAgo;
				break;
			default:
				from = undefined;
		}

		setLocalFilter((prev) => ({
			...prev,
			from: from ? from * 1000 : undefined,
		}));
	}, [timeRange]);

	const handleRunSelection = useCallback(
		async (run: ILogMetadata) => {
			if (currentMetadata?.run_id === run.run_id) {
				setSelectedRunId(undefined);
				setCurrentMetadata(undefined);
				onVersionChange(undefined);
				return;
			}

			setSelectedRunId(run.run_id);
			setCurrentMetadata(run);
			onVersionChange(
				isCurrentBoardVersion(run.version, version)
					? undefined
					: parseVersion(run.version),
			);

			try {
				const logs: ILog[] = [];
				const pageSize = 1000;
				let offset = 0;

				while (true) {
					const batch = await backend.boardState.queryRun(
						run,
						"",
						offset,
						pageSize,
					);
					if (batch.length === 0) {
						break;
					}

					logs.push(...batch);

					if (batch.length < pageSize) {
						break;
					}

					offset += batch.length;
				}

				if (
					useLogAggregation.getState().currentMetadata?.run_id === run.run_id
				) {
					setCurrentMetadata(hydrateMetadataFromLogs(run, logs));
				}
			} catch {
				if (
					useLogAggregation.getState().currentMetadata?.run_id === run.run_id
				) {
					setCurrentMetadata(run);
				}
			} finally {
				setSelectedRunId((current) =>
					current === run.run_id ? undefined : current,
				);
			}
		},
		[
			backend.boardState,
			currentMetadata?.run_id,
			onVersionChange,
			setCurrentMetadata,
			version,
		],
	);

	const rootRef = useRef<HTMLDivElement>(null);
	const runsRef = useRef(currentLogs);
	runsRef.current = currentLogs;
	const attachedRunId = currentMetadata?.run_id;
	useDenResolver(rootRef, {
		at: () => null,
		rectOf: () => null,
		focus: (target) => {
			if (target.kind !== "run" || target.board_id !== boardId) return;
			if (target.id === attachedRunId) return;
			const run = runsRef.current?.find((entry) => entry.run_id === target.id);
			if (run) void handleRunSelection(run);
		},
	});

	// Cloud only — the promote route grades the recorded run server-side. Runs
	// with no event id (test starts, direct board invokes) have no suite to
	// join, so the item is hidden for them.
	const promoteSupported =
		typeof backend.eventState.promoteRegressionFixture === "function";
	const handleAddToRegressionSet = useCallback(
		async (run: ILogMetadata) => {
			const promoteRegressionFixture =
				backend.eventState.promoteRegressionFixture;
			if (!promoteRegressionFixture || !run.event_id) return;
			try {
				await promoteRegressionFixture.call(
					backend.eventState,
					appId,
					run.event_id,
					run.run_id,
				);
				toast.success(
					t("addedToRegressionSet", "Run added to the regression set"),
				);
			} catch (error) {
				toast.error(getErrorMessage(error));
			}
		},
		[appId, backend.eventState, t],
	);

	// Listings leave the recorded payload empty. A remote event run resolves
	// node and input through the corpus payload endpoint (a canary run's row
	// may name another variant's node); every other run replays its payload
	// sidecar.
	const handleReRun = useCallback(
		async (run: ILogMetadata) => {
			let nodeId = run.node_id;
			let payload: object | undefined =
				parseUint8ArrayToJson(run.payload) ?? undefined;
			const getCorpusPayload = backend.eventState.getCorpusPayload;
			const getRunPayload = backend.boardState.getRunPayload;
			try {
				if (run.is_remote && run.event_id && getCorpusPayload) {
					const entry = await getCorpusPayload.call(
						backend.eventState,
						appId,
						run.event_id,
						run.run_id,
						"remote",
					);
					nodeId = entry.node_id;
					payload = entry.payload as object;
				} else if (payload === undefined && getRunPayload) {
					payload = await getRunPayload.call(
						backend.boardState,
						appId,
						boardId,
						run.run_id,
					);
				}
			} catch (error) {
				toast.error(getErrorMessage(error));
				return;
			}
			const node = nodes[nodeId];
			if (!node) {
				toast.error(t("nodeNotFound", "Node not found"));
				return;
			}
			await executeBoard(node, payload);
		},
		[
			appId,
			boardId,
			backend.boardState,
			backend.eventState,
			executeBoard,
			nodes,
			t,
		],
	);

	const panel = variant === "panel";
	const toolbarSlot = usePanelToolbarSlot();
	// In the panel the controls live in the tab strip, so the body is all list.
	const hoisted = panel && toolbarSlot !== null;

	const actions = (
		<div className="flex shrink-0 flex-row items-center gap-1.5">
			<Button
				variant={heatmapEnabled ? "default" : "outline"}
				size={panel ? "sm" : "icon"}
				className={panel ? "size-7 p-0" : undefined}
				title={t(
					"activityHeatmapOverlayRunCountsAndErrorsPerNode",
					"Activity heatmap — overlay run counts and errors per node",
				)}
				aria-pressed={heatmapEnabled}
				onClick={() => {
					const next = !heatmapEnabled;
					setHeatmapEnabled(next);
					// Remote runs only carry per-node summaries when explicitly
					// requested — refetch once so the heatmap has data.
					if (next) void refetchLogs(backend);
				}}
			>
				<FlameIcon className="w-4 h-4" />
			</Button>
			<Button
				variant={"outline"}
				size={panel ? "sm" : "icon"}
				className={panel ? "size-7 p-0" : undefined}
				title={t("refresh", "Refresh")}
				onClick={() => refetchLogs(backend)}
			>
				<RefreshCcwIcon className="w-4 h-4" />
			</Button>
		</div>
	);

	const filters = (
		<div
			className={cn(
				"flex flex-row items-center gap-2",
				panel &&
					"shrink-0 [&_[data-slot=select-trigger]]:h-7 [&_[data-slot=select-trigger]]:text-xs",
				hoisted &&
					"gap-1.5 [&_[data-slot=select-trigger]]:h-6 [&_[data-slot=select-trigger]]:text-[11px]",
			)}
		>
			<Select
				value={timeRange}
				onValueChange={(value) => {
					setTimeRange(value);
				}}
			>
				<SelectTrigger className="max-w-45">
					<SelectValue placeholder={t("timeRange", "Time Range")} />
				</SelectTrigger>
				<SelectContent>
					<SelectItem value="last_5_minutes">
						{t("5Minutes", "5 Minutes")}
					</SelectItem>
					<SelectItem value="last_30_minutes">
						{t("30Minutes", "30 Minutes")}
					</SelectItem>
					<SelectItem value="last_1_hour">{t("1Hour", "1 Hour")}</SelectItem>
					<SelectItem value="last_5_hours">{t("5Hours", "5 Hours")}</SelectItem>
					<SelectItem value="last_24_hours">
						{t("24Hours", "24 Hours")}
					</SelectItem>
					<SelectItem value="last_30_days">{t("30Days", "30 Days")}</SelectItem>
					<SelectItem value="unlimited">{t("all", "All")}</SelectItem>
				</SelectContent>
			</Select>
			<Select
				value={localFilter.nodeId ?? "all"}
				onValueChange={(value) => {
					setLocalFilter((old) => ({
						...old,
						nodeId: value === "all" ? undefined : value,
					}));
				}}
			>
				<SelectTrigger className="max-w-45">
					<SelectValue placeholder={t("nodes", "Nodes")} />
				</SelectTrigger>
				<SelectContent>
					<SelectItem value="all">{t("all", "All")}</SelectItem>
					{Object.values(nodes)
						.filter((node) => node.start)
						.map((node) => (
							<SelectItem key={node.id} value={node.id}>
								{node.friendly_name}
							</SelectItem>
						))}
				</SelectContent>
			</Select>
			<Select
				value={localFilter.status ?? "all"}
				onValueChange={(value) => {
					let status: ILogLevel | undefined;
					switch (value) {
						case "Debug":
							status = ILogLevel.Debug;
							break;
						case "Warn":
							status = ILogLevel.Warn;
							break;
						case "Error":
							status = ILogLevel.Error;
							break;
						case "Fatal":
							status = ILogLevel.Fatal;
							break;
						default:
							status = undefined;
					}

					setLocalFilter((old) => ({ ...old, status: status }));
				}}
			>
				<SelectTrigger className="max-w-45">
					<SelectValue placeholder="Status" />
				</SelectTrigger>
				<SelectContent>
					<SelectItem value="all">{t("all", "All")}</SelectItem>
					<SelectItem value="Debug">{t("success", "Success")}</SelectItem>
					<SelectItem value="Warn">{t("warning", "Warning")}</SelectItem>
					<SelectItem value="Error">{t("error", "Error")}</SelectItem>
					<SelectItem value="Fatal">{t("fatal", "Fatal")}</SelectItem>
				</SelectContent>
			</Select>
			{panel && (
				<>
					{!hoisted && <span className="flex-1" />}
					{actions}
				</>
			)}
		</div>
	);

	return (
		<div
			ref={rootRef}
			className={cn(
				"flex flex-col bg-background grow h-full max-h-full overflow-hidden",
				panel ? "gap-1.5 p-2" : "gap-2 p-4",
				hoisted && "gap-1 pt-1",
			)}
		>
			{!panel && (
				<div className="flex flex-row items-center justify-between">
					<h3>{t("runs", "Runs")}</h3>
					{actions}
				</div>
			)}
			{hoisted ? createPortal(filters, toolbarSlot) : filters}
			{isLoading && (
				<div className="flex flex-col items-center justify-center gap-2 py-8 h-full">
					<Loader2Icon className="w-6 h-6 animate-spin text-muted-foreground" />
					<p className="text-sm text-muted-foreground">
						{t("loadingRuns", "Loading runs...")}
					</p>
				</div>
			)}
			{!isLoading && (!currentLogs || currentLogs.length === 0) && panel && (
				<div className="flex flex-1 flex-col items-center justify-center gap-1 text-center">
					<ScrollIcon className="size-5 text-muted-foreground/60" />
					<p className="text-sm font-medium">{t("noRuns", "No runs")}</p>
					<p className="text-xs text-muted-foreground">
						{t(
							"noRunsFoundYetStartAnEventToSeeYourResultsHere",
							"No runs found yet, start an event to see your results here!",
						)}
					</p>
				</div>
			)}
			{!isLoading && (!currentLogs || currentLogs.length === 0) && !panel && (
				<EmptyState
					className="mt-2 h-full"
					icons={[LogsIcon, ScrollIcon, CheckCircle2Icon]}
					description={t(
						"noRunsFoundYetStartAnEventToSeeYourResultsHere",
						"No runs found yet, start an event to see your results here!",
					)}
					title={t("noLogs", "No Logs")}
				/>
			)}
			<div
				ref={listRef}
				className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto"
			>
				{currentLogs?.map((run) => (
					<div
						key={run.run_id}
						{...appDenProps({
							kind: "run",
							appId,
							boardId,
							id: run.run_id,
							label: runName(run),
						})}
						className={`flex shrink-0 flex-row gap-2 items-center justify-between border p-2 rounded-md ${currentMetadata?.run_id === run.run_id ? "bg-muted/50" : "hover:bg-muted/50"}`}
					>
						<button
							type="button"
							className="flex flex-1 min-w-0 flex-row gap-2 items-center justify-between"
							onClick={() => {
								void handleRunSelection(run);
							}}
						>
							<div className="flex min-w-0 flex-col gap-2 items-start justify-center">
								<div className="flex flex-row gap-2 items-center">
									{run.is_remote ? (
										<span title={t("remoteExecution", "Remote execution")}>
											<CloudIcon className="w-3 h-3 text-blue-500" />
										</span>
									) : (
										<span title={t("localExecution", "Local execution")}>
											<HardDriveIcon className="w-3 h-3 text-muted-foreground" />
										</span>
									)}
									<small className="leading-none">{runName(run)}</small>
									<small className="text-muted-foreground">
										{isCurrentBoardVersion(run.version, version)
											? "Latest"
											: `${run.version}`}
									</small>
									<InstanceChip instance={run.instance} />
									{(run.logs_not_kept ?? 0) > 0 ? (
										<span
											className="rounded border px-1 text-[10px] leading-4 text-muted-foreground"
											title={t(
												"runLogsNotKeptHint",
												"Finished without warnings, so its logs were not stored.",
											)}
										>
											{t("runLogsNotKept", "Quiet")}
										</span>
									) : null}
								</div>

								<small className="text-muted-foreground leading-none">
									{formatRelativeTime(
										{
											nanos_since_epoch: (run.start % 1_000_000) * 1000,
											secs_since_epoch: Math.floor(run.start / 1_000_000),
										},
										"narrow",
									)}
								</small>
								{run.error_message ? (
									<RunErrorLine message={run.error_message} />
								) : null}
							</div>
							<div className="flex shrink-0 flex-row items-center gap-2">
								{selectedRunId === run.run_id && (
									<Loader2Icon className="w-3 h-3 animate-spin text-muted-foreground" />
								)}
								<div className="flex flex-row gap-2 items-center">
									<small className="text-muted-foreground">
										{formatDuration(Math.abs(run.end - run.start))}
									</small>

									<div>
										{logLevelFromNumber(run.log_level) === ILogLevel.Debug && (
											<CheckCircle2Icon className="w-3 h-3 text-green-500" />
										)}
										{logLevelFromNumber(run.log_level) === ILogLevel.Info && (
											<CheckCircle2Icon className="w-3 h-3 text-green-500" />
										)}
										{logLevelFromNumber(run.log_level) === ILogLevel.Warn && (
											<TriangleAlertIcon className="w-3 h-3 text-yellow-500" />
										)}
										{logLevelFromNumber(run.log_level) === ILogLevel.Error && (
											<CircleXIcon className="w-3 h-3 text-red-500" />
										)}
										{logLevelFromNumber(run.log_level) === ILogLevel.Fatal && (
											<BanIcon className="w-3 h-3 text-red-800" />
										)}
									</div>
								</div>
							</div>
						</button>
						<DropdownMenu>
							<DropdownMenuTrigger asChild>
								<Button
									type="button"
									aria-label={t("logActions", "Log Actions")}
									size={"icon"}
									className="px-0 mx-0 w-4 shrink-0"
									variant={"ghost"}
								>
									<EllipsisVerticalIcon className="w-4 h-4" />
								</Button>
							</DropdownMenuTrigger>
							<DropdownMenuContent>
								<DropdownMenuLabel>
									{t("logActions", "Log Actions")}
								</DropdownMenuLabel>
								<DropdownMenuSeparator />
								<DropdownMenuItem
									onClick={() => {
										onFocusNode(run.node_id);
									}}
									className="flex flex-row gap-2 items-center"
								>
									<CornerRightUpIcon className="w-4 h-4" />
									{t("goToEvent", "Go to Event")}
								</DropdownMenuItem>
								<DropdownMenuItem
									onClick={() => {
										void handleReRun(run);
									}}
									className="flex flex-row gap-2 items-center"
								>
									<RefreshCcwIcon className="w-4 h-4" />
									{t("rerun", "Re-Run")}
								</DropdownMenuItem>
								{promoteSupported && run.event_id && (
									<DropdownMenuItem
										onClick={() => {
											void handleAddToRegressionSet(run);
										}}
										className="flex flex-row gap-2 items-center"
									>
										<FlaskConicalIcon className="w-4 h-4" />
										{t("addToRegressionSet", "Add to regression set")}
									</DropdownMenuItem>
								)}
							</DropdownMenuContent>
						</DropdownMenu>
					</div>
				))}
				{hasMore && (
					<div ref={loadMoreRef} className="flex shrink-0 justify-center py-2">
						<Button
							variant="ghost"
							size="sm"
							disabled={isLoadingMore}
							onClick={() => void loadMoreLogs(backend)}
						>
							{isLoadingMore && <Loader2Icon className="size-4 animate-spin" />}
							{isLoadingMore
								? t("loadingRuns", "Loading runs...")
								: loadMoreFailed
									? t("retry", "Retry")
									: t("loadMore", "Load more")}
						</Button>
					</div>
				)}
			</div>
		</div>
	);
};

export const FlowRuns = memo(
	FlowRunsComponent,
	(prev, next) =>
		prev.appId === next.appId &&
		prev.boardId === next.boardId &&
		prev.executeBoard === next.executeBoard &&
		prev.onFocusNode === next.onFocusNode &&
		// shallow compare nodes object by reference
		prev.nodes === next.nodes,
);
