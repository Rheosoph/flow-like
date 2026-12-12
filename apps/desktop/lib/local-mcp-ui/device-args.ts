import { runPayloadProblem } from "@flow-like/flow-like-ui/lib/device-management/event-run";

const IDENTIFIER = /^[A-Za-z0-9_:.-]{1,128}$/u;
const MAX_PAGE = 1_000_000;
export const MAX_RUNS_LIMIT = 20;
export const MAX_LOG_LIMIT = 50;

export const LIFECYCLE_ACTIONS = [
	"start",
	"stop",
	"restart",
	"scale",
	"remove",
] as const;
export type LifecycleAction = (typeof LIFECYCLE_ACTIONS)[number];

type Args = Readonly<Record<string, unknown>>;

export interface PageArgs {
	readonly offset?: number;
	readonly limit?: number;
}

export interface LogsArgs extends PageArgs {
	readonly placementId: string;
	readonly runId: string;
	readonly nodeId?: string;
	readonly minLevel?: number;
}

export interface RunEventArgs {
	readonly deviceId: string;
	readonly placementId: string;
	readonly eventId: string;
	readonly expectedRevision?: number;
	readonly payload?: Record<string, unknown>;
}

export interface LifecycleArgs {
	readonly deviceId: string;
	readonly placementId: string;
	readonly action: LifecycleAction;
	readonly replicas?: number;
	readonly expectedRevision?: number;
}

export function identifier(args: Args, key: string): string {
	const value = args[key];
	if (typeof value !== "string" || !IDENTIFIER.test(value))
		throw new Error(
			`${key} is required and may only use letters, digits and _ : . - (1-128 characters).`,
		);
	return value;
}

function optionalIdentifier(args: Args, key: string): string | undefined {
	return args[key] === undefined || args[key] === null
		? undefined
		: identifier(args, key);
}

function optionalInteger(
	args: Args,
	key: string,
	min: number,
	max: number,
): number | undefined {
	const value = args[key];
	if (value === undefined || value === null) return undefined;
	if (
		!Number.isInteger(value) ||
		(value as number) < min ||
		(value as number) > max
	)
		throw new Error(`${key} must be an integer from ${min} to ${max}.`);
	return value as number;
}

export function parsePage(args: Args, maxLimit: number): PageArgs {
	const offset = optionalInteger(args, "offset", 0, MAX_PAGE);
	const limit = optionalInteger(args, "limit", 1, maxLimit);
	return {
		...(offset === undefined ? {} : { offset }),
		...(limit === undefined ? {} : { limit }),
	};
}

export function parseLogsArgs(args: Args): LogsArgs {
	const nodeId = optionalIdentifier(args, "node_id");
	const minLevel = optionalInteger(args, "min_level", 0, 4);
	return {
		placementId: identifier(args, "placement_id"),
		runId: identifier(args, "run_id"),
		...parsePage(args, MAX_LOG_LIMIT),
		...(nodeId === undefined ? {} : { nodeId }),
		...(minLevel === undefined ? {} : { minLevel }),
	};
}

export function parseRunEventArgs(args: Args): RunEventArgs {
	const payload = args.payload;
	if (
		payload !== undefined &&
		payload !== null &&
		(typeof payload !== "object" || Array.isArray(payload))
	)
		throw new Error("payload must be an object of field names to values.");
	const record = (payload ?? undefined) as Record<string, unknown> | undefined;
	const problem = runPayloadProblem(record);
	if (problem === "too_many")
		throw new Error("payload may have at most 64 fields.");
	if (problem === "too_large")
		throw new Error("payload may be at most 12288 bytes of JSON.");
	const expectedRevision = optionalInteger(
		args,
		"expected_revision",
		0,
		Number.MAX_SAFE_INTEGER,
	);
	return {
		deviceId: identifier(args, "device_id"),
		placementId: identifier(args, "placement_id"),
		eventId: identifier(args, "event_id"),
		...(expectedRevision === undefined ? {} : { expectedRevision }),
		...(record ? { payload: record } : {}),
	};
}

export function parseLifecycleArgs(
	args: Args,
	action: LifecycleAction,
): LifecycleArgs {
	const replicas = optionalInteger(args, "replicas", 1, 32);
	if (action === "scale" && replicas === undefined)
		throw new Error("scale requires replicas (1-32).");
	const expectedRevision = optionalInteger(
		args,
		"expected_revision",
		0,
		Number.MAX_SAFE_INTEGER,
	);
	if (action === "remove" && expectedRevision === undefined)
		throw new Error(
			"remove requires expected_revision (the placement's config_revision from inspect).",
		);
	return {
		deviceId: identifier(args, "device_id"),
		placementId: identifier(args, "placement_id"),
		action,
		...(action === "scale" && replicas !== undefined ? { replicas } : {}),
		...(expectedRevision === undefined ? {} : { expectedRevision }),
	};
}
