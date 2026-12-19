import type { IRunInstance } from "../../../lib/schema/flow/log-metadata";

export const KNOWN_TIER_IDS = ["micro", "small", "medium", "max"] as const;
export type KnownTierId = (typeof KNOWN_TIER_IDS)[number];

export const KNOWN_HOSTS = [
	"aws-lambda-arm64",
	"aws-lambda",
	"kubernetes",
	"azure",
	"gcp",
	"docker",
	"desktop",
] as const;
export type KnownHost = (typeof KNOWN_HOSTS)[number];

export function isKnownTier(id: string): id is KnownTierId {
	return (KNOWN_TIER_IDS as readonly string[]).includes(id);
}

export function isKnownHost(id: string): id is KnownHost {
	return (KNOWN_HOSTS as readonly string[]).includes(id);
}

export function capitalize(value: string): string {
	return value.length === 0 ? value : value[0].toUpperCase() + value.slice(1);
}

function trimFraction(value: number): string {
	return Number.isInteger(value) ? String(value) : value.toFixed(1);
}

export function formatMemory(mb: number): string {
	if (mb >= 1024)
		return `${trimFraction(Math.round((mb / 1024) * 10) / 10)} GB`;
	return `${Math.round(mb)} MB`;
}

export function roundUpMemory(mb: number, step = 100): number {
	return Math.ceil(mb / step) * step;
}

export function hasInstanceInfo(
	instance: IRunInstance | null | undefined,
): instance is IRunInstance {
	return (
		!!instance &&
		(!!instance.tier ||
			instance.memory_mb != null ||
			instance.peak_mb != null ||
			!!instance.host ||
			!!instance.retry_of ||
			!!instance.change)
	);
}

export const DEFAULT_STEP_DOWN_RUNS = 10;

export function shortRunId(runId: string): string {
	return runId.slice(0, 8);
}
