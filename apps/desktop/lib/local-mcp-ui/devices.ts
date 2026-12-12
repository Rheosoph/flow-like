import {
	type DeviceMetricField,
	METRICS_HISTORY_FIELDS,
	type PlacementMetricField,
	readMetricsHistory,
} from "@flow-like/flow-like-ui/lib/device-management/agent-reads";
import {
	cancelRun,
	readRun,
	runEvent,
} from "@flow-like/flow-like-ui/lib/device-management/event-run";
import {
	readExecutionLogs,
	readExecutionRuns,
} from "@flow-like/flow-like-ui/lib/device-management/execution-logs";
import { readDeviceInspection } from "@flow-like/flow-like-ui/lib/device-management/inspection";
import type {
	AgentFeatures,
	InspectionPlus,
	PlacementStatusPlus,
} from "@flow-like/flow-like-ui/lib/device-management/model/types";
import {
	readHostedModels,
	readModelsOverview,
} from "@flow-like/flow-like-ui/lib/device-management/models";
import type { ManagementCall } from "@flow-like/flow-like-ui/lib/device-management/telemetry";
import { managementRejection } from "@flow-like/flow-like-ui/lib/device-management/types";
import type {
	DeviceWorkspace,
	KeyState,
} from "@flow-like/flow-like-ui/lib/device-management/workspace/types";
import { listDevices } from "@flow-like/flow-like-ui/lib/devices";
import {
	LIFECYCLE_ACTIONS,
	type LifecycleAction,
	MAX_RUNS_LIMIT,
	identifier,
	parseLifecycleArgs,
	parseLogsArgs,
	parsePage,
	parseRunEventArgs,
} from "./device-args";
import { ensureDeviceWorkspace } from "./device-workspace";
import type { LocalMcpUiContext, LocalMcpUiHandler } from "./handlers";

const MAX_EVENTS = 50;

export const LOCKED_HINT =
	"Call device_control with operation unlock: the person types the device password in the Flow-Like window (it is never taken through MCP). Then retry.";

const KEY_STATE_HINT: Readonly<Record<KeyState, string>> = {
	none: "has no key vault on this computer",
	stale: "has outdated keys on this computer",
	locked: "is locked",
	unlocking: "is still unlocking",
	unlocked: "is unlocked",
	held_elsewhere: "is unlocked in another Flow-Like window or tab",
	blocked: "cannot be unlocked here",
};

async function deviceLabel(
	workspace: DeviceWorkspace,
	deviceId: string,
): Promise<string> {
	try {
		const rows = await listDevices(workspace.deps.api, workspace.deps.profile);
		const row = rows.find((candidate) => candidate.device_id === deviceId);
		const name = row?.display_name || row?.name;
		return name ? `"${name}" (${deviceId})` : deviceId;
	} catch {
		return deviceId;
	}
}

async function withDevice<T>(
	deviceId: string,
	context: LocalMcpUiContext,
	run: (call: ManagementCall, workspace: DeviceWorkspace) => Promise<T>,
): Promise<T> {
	context.signal.throwIfAborted();
	const workspace = await ensureDeviceWorkspace(context.signal);
	const state = workspace.keys.snapshot(deviceId).state;
	if (state !== "unlocked")
		throw new Error(
			`Device ${await deviceLabel(workspace, deviceId)} ${KEY_STATE_HINT[state]}. ${LOCKED_HINT}`,
		);
	workspace.touch(deviceId);
	const release = workspace.live.acquire(deviceId, "operation");
	try {
		return await run(
			workspace.live.call(deviceId, { lane: "user", signal: context.signal }),
			workspace,
		);
	} finally {
		release();
	}
}

async function freshInspection(
	call: ManagementCall,
	deviceId: string,
): Promise<InspectionPlus> {
	return readDeviceInspection(call, deviceId);
}

async function featuresOf(
	call: ManagementCall,
	workspace: DeviceWorkspace,
	deviceId: string,
): Promise<AgentFeatures> {
	return (
		workspace.live.inspection(deviceId)?.value.features ??
		(await freshInspection(call, deviceId)).features
	);
}

async function revisionOf(
	call: ManagementCall,
	deviceId: string,
	placementId: string,
	given: number | undefined,
): Promise<number> {
	if (given !== undefined) return given;
	const placement = (await freshInspection(call, deviceId)).placements.find(
		(row) => row.id === placementId,
	);
	if (!placement)
		throw new Error(
			`Placement ${placementId} is not on device ${deviceId}. List placements with the inspect operation.`,
		);
	return placement.config_revision;
}

function compactPlacement(row: PlacementStatusPlus) {
	return {
		id: row.id,
		project_id: row.project_id,
		deployment_id: row.deployment_id,
		revision: row.revision,
		desired_state: row.desired_state,
		observed_state: row.observed_state,
		config_revision: row.config_revision,
		applied_revision: row.applied_revision,
		desired_replicas: row.desired_replicas,
		running_replicas: row.running_replicas,
		ready_replicas: row.ready_replicas,
		max_replicas: row.max_replicas,
		source: row.source,
		last_error: row.last_error,
		restarts: row.restarts,
		events: row.events?.slice(0, MAX_EVENTS),
		schedule_count: row.schedules?.length,
		bot_count: row.bots?.length,
	};
}

function unsupported(feature: string) {
	return {
		unsupported: feature,
		message: "Update the device agent to read this.",
	};
}

const keyStates: LocalMcpUiHandler = async (_args, context) =>
	(await ensureDeviceWorkspace(context.signal)).keys.list().map((session) => ({
		device_id: session.deviceId,
		state: session.state,
		role: session.role,
		can_sign: session.canSign,
		keep_unlocked: session.keepUnlocked,
		held_for_models: session.heldForModels ?? false,
	}));

const inspect: LocalMcpUiHandler = (args, context) =>
	withDevice(identifier(args, "device_id"), context, async (call) => {
		const deviceId = identifier(args, "device_id");
		const inspection = await freshInspection(call, deviceId);
		return {
			device_id: deviceId,
			boot_id: inspection.boot_id,
			agent_version: inspection.agentVersion,
			features: inspection.features,
			host: inspection.host,
			host_operation: inspection.hostOperation,
			unhealthy_tasks: inspection.tasks?.filter((task) => task.state !== "ok"),
			placements: inspection.placements.map(compactPlacement),
		};
	});

const listRuns: LocalMcpUiHandler = (args, context) => {
	const deviceId = identifier(args, "device_id");
	const placementId = identifier(args, "placement_id");
	const page = parsePage(args, MAX_RUNS_LIMIT);
	return withDevice(deviceId, context, async (call, workspace) => {
		const answer = await readExecutionRuns(
			call,
			await featuresOf(call, workspace, deviceId),
			{ placementId, ...page },
		);
		return answer.kind === "ok" ? answer.data : unsupported(answer.feature);
	});
};

const runLogs: LocalMcpUiHandler = (args, context) => {
	const deviceId = identifier(args, "device_id");
	const input = parseLogsArgs(args);
	return withDevice(deviceId, context, async (call, workspace) => {
		const answer = await readExecutionLogs(
			call,
			await featuresOf(call, workspace, deviceId),
			input,
		);
		return answer.kind === "ok" ? answer.data : unsupported(answer.feature);
	});
};

function metricFields(args: Record<string, unknown>, placement: boolean) {
	const allowed: readonly string[] = placement
		? METRICS_HISTORY_FIELDS.placement
		: METRICS_HISTORY_FIELDS.device;
	const fields = args.fields ?? allowed.slice(0, 2);
	if (
		!Array.isArray(fields) ||
		!fields.every(
			(field) => typeof field === "string" && allowed.includes(field),
		)
	)
		throw new Error(`fields must be a list of: ${allowed.join(", ")}.`);
	return fields as string[];
}

const metrics: LocalMcpUiHandler = (args, context) => {
	const deviceId = identifier(args, "device_id");
	const placementId =
		args.placement_id === undefined ? null : identifier(args, "placement_id");
	const fields = metricFields(args, placementId !== null);
	const { offset, limit } = parsePage(
		{ offset: args.after, limit: args.limit },
		256,
	);
	return withDevice(deviceId, context, async (call, workspace) => {
		const features = await featuresOf(call, workspace, deviceId);
		const base = { after: offset, limit };
		const answer = await readMetricsHistory(
			call,
			features,
			placementId === null
				? { ...base, placementId, fields: fields as DeviceMetricField[] }
				: { ...base, placementId, fields: fields as PlacementMetricField[] },
		);
		return answer.kind === "ok" ? answer.data : unsupported(answer.feature);
	});
};

const models: LocalMcpUiHandler = (args, context) => {
	const deviceId = identifier(args, "device_id");
	const list = args.list === true;
	const { limit } = parsePage(args, 32);
	const after = typeof args.after === "string" ? args.after : undefined;
	return withDevice(deviceId, context, async (call, workspace) => {
		const features = await featuresOf(call, workspace, deviceId);
		const answer = list
			? await readHostedModels(call, features, { after, limit })
			: await readModelsOverview(call, features);
		return answer.kind === "ok" ? answer.data : unsupported(answer.feature);
	});
};

const startRun: LocalMcpUiHandler = (args, context) => {
	const input = parseRunEventArgs(args);
	return withDevice(input.deviceId, context, async (call) => {
		const operationId = `mcp-${crypto.randomUUID()}`;
		const answer = await runEvent(
			call,
			{
				placementId: input.placementId,
				eventId: input.eventId,
				expectedRevision: await revisionOf(
					call,
					input.deviceId,
					input.placementId,
					input.expectedRevision,
				),
				...(input.payload ? { payload: input.payload } : {}),
			},
			operationId,
		);
		return answer.kind === "accepted"
			? { operation_id: operationId, run: answer.run }
			: { rejected: answer.rejection };
	});
};

const readRunHandler: LocalMcpUiHandler = (args, context) => {
	const deviceId = identifier(args, "device_id");
	const operationId = identifier(args, "operation_id");
	return withDevice(deviceId, context, async (call) => {
		const run = await readRun(call, operationId);
		return run
			? { operation_id: operationId, run }
			: {
					operation_id: operationId,
					run: null,
					message: "The device does not know this run (any more).",
				};
	});
};

const cancelRunHandler: LocalMcpUiHandler = (args, context) => {
	const deviceId = identifier(args, "device_id");
	const operationId = identifier(args, "operation_id");
	return withDevice(deviceId, context, async (call) => ({
		operation_id: operationId,
		cancelled: await cancelRun(call, operationId),
	}));
};

const lifecycle: LocalMcpUiHandler = (args, context) => {
	const action = args.action;
	if (!LIFECYCLE_ACTIONS.includes(action as LifecycleAction))
		throw new Error(`action must be one of ${LIFECYCLE_ACTIONS.join(", ")}.`);
	const input = parseLifecycleArgs(args, action as LifecycleAction);
	return withDevice(input.deviceId, context, async (call) => {
		const response = await call({
			type: input.action,
			placement_id: input.placementId,
			expected_revision: await revisionOf(
				call,
				input.deviceId,
				input.placementId,
				input.expectedRevision,
			),
			...(input.replicas === undefined ? {} : { replicas: input.replicas }),
		});
		const rejection = managementRejection(response);
		if (rejection) return { rejected: rejection };
		return {
			state: response.state,
			operation_id: response.operation_id,
			note: "The device accepted the command; read the placement with inspect to see it take effect.",
		};
	});
};

/** Device management operations the local MCP server runs through the main window. */
export const deviceHandlers: Readonly<Record<string, LocalMcpUiHandler>> = {
	"devices.key_states": keyStates,
	"devices.inspect": inspect,
	"devices.list_runs": listRuns,
	"devices.run_logs": runLogs,
	"devices.metrics": metrics,
	"devices.models": models,
	"devices.run_event": startRun,
	"devices.read_run": readRunHandler,
	"devices.cancel_run": cancelRunHandler,
	"devices.lifecycle": lifecycle,
};
