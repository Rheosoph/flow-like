import type {
	DeployDriverRequest,
	DeployTargetPatch,
} from "@flow-like/flow-like-ui/components/settings/devices/deploy/deploy-driver";
import type { DeployDraft } from "@flow-like/flow-like-ui/lib/device-management/model/deploy-plan";
import { identifier } from "./device-args";

type Args = Readonly<Record<string, unknown>>;

export const DEFAULT_SETTLE_SECONDS = 20;
export const MAX_SETTLE_SECONDS = 60;
export const MAX_WAIT_SECONDS = 100;
const MAX_DEVICES = 32;

const ENUMS: Readonly<Record<string, readonly string[]>> = {
	version: ["newest", "keep"],
	scope: ["app", "events", "event"],
	split: ["one", "per_event"],
	secretsMode: ["same", "per_device"],
	order: ["one", "all", "first"],
	strategy: ["auto", "safe", "quick"],
};
const BOOLEANS = new Set([
	"hostOnDemand",
	"start",
	"stopOnFail",
	"acceptRemovedEvents",
	"keepEvents",
]);
const TEXT_MAPS = new Set(["vars", "secrets", "serviceIds"]);
const LISTS = new Set(["events", "ownService"]);
const OBJECTS = new Set(["endpoint", "isolation", "approval"]);
const NULLABLE_OBJECTS = new Set(["spending", "writes"]);
const NUMBERS = new Set(["maxInstances"]);

/** What a caller may change of the wizard's draft; the entry, app, deploy id, targets and edited list stay the wizard's. */
export const DRAFT_KEYS = [
	...Object.keys(ENUMS),
	...BOOLEANS,
	...TEXT_MAPS,
	...LISTS,
	...OBJECTS,
	...NULLABLE_OBJECTS,
	...NUMBERS,
].sort();

const OVER_KEYS = new Set([
	"vars",
	"secrets",
	"host",
	"port",
	"certificateId",
	"token",
	"isolation",
	"spendingLimitMicros",
	"allowUnencrypted",
	"trustAgent",
	"scheduleTwice",
	"acknowledged",
	"removeOverrides",
]);

export interface DeployArgs {
	readonly request: DeployDriverRequest;
	/** Seconds to follow a started run before answering. */
	readonly waitSeconds: number;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
	!!value && typeof value === "object" && !Array.isArray(value);

function textMap(value: unknown, field: string): Record<string, string> {
	if (
		!isRecord(value) ||
		Object.values(value).some((entry) => typeof entry !== "string")
	)
		throw new Error(`${field} must be an object of string values.`);
	return value as Record<string, string>;
}

function textList(value: unknown, field: string): string[] {
	if (!Array.isArray(value) || value.some((entry) => typeof entry !== "string"))
		throw new Error(`${field} must be an array of strings.`);
	return value as string[];
}

function draftField(key: string, value: unknown): unknown {
	const field = `draft.${key}`;
	const allowed = ENUMS[key];
	if (allowed) {
		if (typeof value !== "string" || !allowed.includes(value))
			throw new Error(`${field} must be one of ${allowed.join(", ")}.`);
		return value;
	}
	if (BOOLEANS.has(key)) {
		if (typeof value !== "boolean")
			throw new Error(`${field} must be true or false.`);
		return value;
	}
	if (TEXT_MAPS.has(key)) return textMap(value, field);
	if (LISTS.has(key)) return textList(value, field);
	if (NUMBERS.has(key)) {
		if (!Number.isInteger(value))
			throw new Error(`${field} must be an integer.`);
		return value;
	}
	if (OBJECTS.has(key) || NULLABLE_OBJECTS.has(key)) {
		if (value === null && NULLABLE_OBJECTS.has(key)) return null;
		if (!isRecord(value))
			throw new Error(
				`${field} must be an object; read its shape from the plan operation's draft.`,
			);
		return value;
	}
	throw new Error(
		`draft.${key} cannot be set. Settable fields: ${DRAFT_KEYS.join(", ")}.`,
	);
}

export function parseDraftPatch(value: unknown): Partial<DeployDraft> {
	if (value === undefined || value === null) return {};
	if (!isRecord(value))
		throw new Error("draft must be an object of draft fields to change.");
	return Object.fromEntries(
		Object.entries(value).map(([key, entry]) => [key, draftField(key, entry)]),
	) as Partial<DeployDraft>;
}

function targetPatch(deviceId: string, value: unknown): DeployTargetPatch {
	if (!isRecord(value))
		throw new Error(
			`targets.${deviceId} must be an object with choices, serveBoth or over.`,
		);
	const patch: DeployTargetPatch = {};
	for (const [key, entry] of Object.entries(value)) {
		if (key === "serveBoth")
			patch.serveBoth = textList(entry, `targets.${deviceId}.serveBoth`);
		else if (key === "choices") {
			if (!isRecord(entry))
				throw new Error(
					`targets.${deviceId}.choices must map planned service keys to {kind: "new"} or {kind: "update" | "add", serviceId}.`,
				);
			patch.choices = entry as DeployTargetPatch["choices"];
		} else if (key === "over") {
			if (!isRecord(entry))
				throw new Error(`targets.${deviceId}.over must be an object.`);
			const unknown = Object.keys(entry).filter((name) => !OVER_KEYS.has(name));
			if (unknown.length)
				throw new Error(
					`targets.${deviceId}.over.${unknown[0]} cannot be set. Settable: ${[...OVER_KEYS].join(", ")}.`,
				);
			for (const name of ["vars", "secrets"] as const)
				if (entry[name] !== undefined)
					textMap(entry[name], `targets.${deviceId}.over.${name}`);
			patch.over = entry as DeployTargetPatch["over"];
		} else
			throw new Error(
				`targets.${deviceId}.${key} cannot be set. Settable: choices, serveBoth, over.`,
			);
	}
	return patch;
}

export function parseTargetPatches(
	value: unknown,
): Record<string, DeployTargetPatch> {
	if (value === undefined || value === null) return {};
	if (!isRecord(value))
		throw new Error("targets must be an object keyed by device id.");
	return Object.fromEntries(
		Object.entries(value).map(([deviceId, entry]) => {
			identifier({ deviceId }, "deviceId");
			return [deviceId, targetPatch(deviceId, entry)];
		}),
	);
}

function seconds(args: Args, key: string, fallback: number, max: number) {
	const value = args[key];
	if (value === undefined || value === null) return fallback;
	if (typeof value !== "number" || !Number.isInteger(value) || value < 0)
		throw new Error(`${key} must be a whole number of seconds.`);
	return Math.min(value, max);
}

function timingsOf(value: unknown): DeployDriverRequest["timings"] {
	if (value === undefined || value === null) return undefined;
	if (
		!isRecord(value) ||
		!Number.isInteger(value.stabilize_seconds) ||
		!Number.isInteger(value.deadline_seconds)
	)
		throw new Error(
			"timings must be {stabilize_seconds (2-60), deadline_seconds (10-600)}.",
		);
	return {
		stabilizeSeconds: value.stabilize_seconds as number,
		deadlineSeconds: value.deadline_seconds as number,
	};
}

function deviceIdsOf(args: Args): string[] {
	const value = args.device_ids ?? [];
	const ids = textList(value, "device_ids");
	if (ids.length > MAX_DEVICES)
		throw new Error(`device_ids takes at most ${MAX_DEVICES} devices.`);
	for (const id of ids) identifier({ id }, "id");
	return [...new Set(ids)];
}

function optional(args: Args, key: string): string | undefined {
	return args[key] === undefined || args[key] === null
		? undefined
		: identifier(args, key);
}

export function parseDeployArgs(args: Args): DeployArgs {
	const action = args.action;
	if (action !== "plan" && action !== "deploy")
		throw new Error("action must be plan or deploy.");
	const appId = identifier(args, "app_id");
	const mode = args.mode;
	if (
		mode !== undefined &&
		mode !== null &&
		mode !== "new" &&
		mode !== "update"
	)
		throw new Error("mode must be new or update.");
	const serviceId = optional(args, "service_id");
	const eventId = optional(args, "event_id");
	const deviceIds = deviceIdsOf(args);
	if (serviceId && deviceIds.length !== 1)
		throw new Error(
			"service_id updates one service on one device: pass exactly one device id.",
		);
	const targets = parseTargetPatches(args.targets);
	if (!deviceIds.length && !Object.keys(targets).length)
		throw new Error("Pass device_ids: the devices to deploy to.");
	const timings = timingsOf(args.timings);
	const request: DeployDriverRequest = {
		route: {
			screen: "deploy",
			deviceIds,
			appId,
			...(serviceId ? { serviceId } : {}),
			...(mode ? { mode } : {}),
			...(eventId ? { eventId } : {}),
		},
		scope: { kind: "app", appId },
		draft: parseDraftPatch(args.draft),
		targets,
		action,
		...(timings ? { timings } : {}),
		...(args.start_stopped === true ? { startStopped: true } : {}),
		settleMs:
			seconds(
				args,
				"settle_seconds",
				DEFAULT_SETTLE_SECONDS,
				MAX_SETTLE_SECONDS,
			) * 1000,
	};
	return {
		request,
		waitSeconds: seconds(args, "wait_seconds", 60, MAX_WAIT_SECONDS),
	};
}

export const RUN_ACTIONS = [
	"status",
	"stop",
	"retry",
	"skip",
	"resume",
] as const;
export type RunAction = (typeof RUN_ACTIONS)[number];

export interface RunArgs {
	readonly action: RunAction;
	readonly deploymentId: string;
	readonly target?: string;
	readonly waitSeconds: number;
}

export function parseRunArgs(args: Args): RunArgs {
	const action = args.action;
	if (!RUN_ACTIONS.includes(action as RunAction))
		throw new Error(`action must be one of ${RUN_ACTIONS.join(", ")}.`);
	const target = args.target;
	if ((action === "retry" || action === "skip") && typeof target !== "string")
		throw new Error(
			`${action} needs target: a row's target from status (device/service).`,
		);
	return {
		action: action as RunAction,
		deploymentId: identifier(args, "deployment_id"),
		...(typeof target === "string" ? { target } : {}),
		waitSeconds: seconds(args, "wait_seconds", 0, MAX_WAIT_SECONDS),
	};
}
