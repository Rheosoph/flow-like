import {
	keyBackupFile,
	packageFile,
	packageFolder,
	safeName,
} from "@flow-like/flow-like-ui/components/settings/devices/setup/setup-state";
import {
	finishSetupActivity,
	setupActivityId,
} from "@flow-like/flow-like-ui/components/settings/devices/setup/use-setup-create";
import { toHubError } from "@flow-like/flow-like-ui/lib/device-management/hub/endpoints";
import {
	deviceKeys,
	queries,
} from "@flow-like/flow-like-ui/lib/device-management/hub/queries";
import type { DeviceWorkspace } from "@flow-like/flow-like-ui/lib/device-management/workspace/types";
import type {
	SetupCreated,
	SetupJobInput,
} from "../../components/local-mcp-setup-job";
import { ensureDeviceWorkspace } from "./device-workspace";
import type { LocalMcpUiContext, LocalMcpUiHandler } from "./handlers";
import { runHostedJob } from "./hosted-jobs";
import {
	type SetupWaitArgs,
	freeFileName,
	parseCreateArgs,
	parseSetupAction,
	parseWaitArgs,
	startInstructions,
} from "./setup-args";

const WAIT_POLL_MS = 5_000;
const NOT_REGISTERED = new Set(["not_found", "forbidden"]);

const OPTIONS_HINT =
	"Pick a name that is free and a target with the mode you want, then call create with confirm = the name. The person types the device password in the Flow-Like window.";
const PACKAGE_WARNING =
	"The package holds a one-time secret that proves the device is the one it was made for: do not share it or read it back; the Flow-Like agent on the device deletes it once the device has registered. The key backup file holds the device's encrypted keys: keep it safe.";

function plural(count: number, noun: string) {
	return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

async function writeUnique(
	directory: string,
	file: string,
	blob: Blob,
): Promise<{ path: string; bytes: number }> {
	const { exists, writeFile } = await import("@tauri-apps/plugin-fs");
	const { join } = await import("@tauri-apps/api/path");
	const chosen = await freeFileName(file, async (candidate) =>
		exists(await join(directory, candidate)),
	);
	const path = await join(directory, chosen);
	await writeFile(path, new Uint8Array(await blob.arrayBuffer()), {
		createNew: true,
	});
	return { path, bytes: blob.size };
}

async function outputDirectory(requested: string | undefined) {
	const { mkdir, exists } = await import("@tauri-apps/plugin-fs");
	const { downloadDir } = await import("@tauri-apps/api/path");
	const directory = requested ?? (await downloadDir());
	if (!(await exists(directory))) await mkdir(directory, { recursive: true });
	return directory;
}

async function writeFiles(
	created: SetupCreated,
	requested: string | undefined,
) {
	try {
		const directory = await outputDirectory(requested);
		const pack = await writeUnique(
			directory,
			packageFile(created.name),
			created.packageBlob,
		);
		const keys = await writeUnique(
			directory,
			keyBackupFile(created.name),
			created.keyBackupBlob,
		);
		return { directory, package: pack, keyBackup: keys };
	} catch (error) {
		const reason = error instanceof Error ? error.message : String(error);
		throw new Error(
			`The device ${created.name} (id ${created.deviceId}) was registered, but its files could not be written: ${reason}. The package is lost with this window: cancel the setup under Settings > Devices > pending setups and create it again with another output_dir.`,
		);
	}
}

const BACKUP_NOTES: Readonly<Record<SetupCreated["backup"], string>> = {
	saved: "The encrypted key backup is saved to the account as well.",
	local_only:
		"The account backup did not go through: the key backup file is the only copy of the keys outside this computer.",
	limit:
		"The account already holds its maximum of key backups, so none was saved: the key backup file is the only copy of the keys outside this computer.",
	off: "No account backup was requested: the key backup file is the only copy of the keys outside this computer.",
};

const options: LocalMcpUiHandler = async (_args, context) => {
	await ensureDeviceWorkspace(context.signal);
	const report = await runHostedJob<Record<string, unknown>>(
		"devices.setup",
		{ action: "options" } satisfies SetupJobInput,
		context.signal,
	);
	return { ...report, hint: OPTIONS_HINT };
};

const create: LocalMcpUiHandler = async (args, context) => {
	const request = parseCreateArgs(args);
	await ensureDeviceWorkspace(context.signal);
	const created = await runHostedJob<SetupCreated>(
		"devices.setup",
		{ action: "create", ...request } satisfies SetupJobInput,
		context.signal,
	);
	const files = await writeFiles(created, request.outputDir);
	const file = packageFile(created.name);
	return {
		deviceId: created.deviceId,
		enrollmentId: created.enrollmentId ?? null,
		name: created.name,
		target: created.target,
		mode: created.mode,
		expiresAt: created.expiresAt,
		startBy: created.releaseEndsAt ?? created.expiresAt,
		files,
		accountBackup: created.backup,
		backupNote: BACKUP_NOTES[created.backup],
		startOnDevice: startInstructions({
			file,
			folder: packageFolder(created.name),
			host: safeName(created.name),
			mode: created.mode,
			deferredDownload: created.deferredDownload,
		}),
		network: `The device needs outbound HTTPS (port 443) to ${created.host}, and its clock within a few minutes of the real time.`,
		warning: PACKAGE_WARNING,
		hint: "Have the person copy the package to the device and run the commands there, then call wait with device_id and enrollment_id.",
	};
};

function deviceReader(workspace: DeviceWorkspace) {
	return (deviceId: string) =>
		workspace.deps.queryClient.fetchQuery({
			...queries.device(workspace.hub, deviceId),
			staleTime: 0,
		});
}

function pause(ms: number, signal: AbortSignal): Promise<void> {
	return new Promise((resolve) => {
		const stop = () => {
			clearTimeout(timer);
			signal.removeEventListener("abort", stop);
			resolve();
		};
		const timer = setTimeout(stop, ms);
		signal.addEventListener("abort", stop, { once: true });
	});
}

function arrived(workspace: DeviceWorkspace, wait: SetupWaitArgs) {
	const itemId = setupActivityId(workspace, wait.enrollmentId);
	if (itemId) finishSetupActivity(workspace, itemId, wait.deviceId);
	const { scopeKey } = workspace;
	for (const queryKey of [
		deviceKeys.list(scopeKey),
		deviceKeys.enrollments(scopeKey, "open"),
		deviceKeys.usage(scopeKey),
	])
		void workspace.deps.queryClient.invalidateQueries({ queryKey });
}

async function waitForDevice(
	args: Record<string, unknown>,
	context: LocalMcpUiContext,
) {
	const wait = parseWaitArgs(args);
	const workspace = await ensureDeviceWorkspace(context.signal);
	const read = deviceReader(workspace);
	const until = Date.now() + wait.waitSeconds * 1000;
	let lastError: string | undefined;
	for (;;) {
		try {
			const row = await read(wait.deviceId);
			lastError = undefined;
			if (typeof row.last_seen_at === "number") {
				arrived(workspace, wait);
				return {
					state: "connected",
					deviceId: wait.deviceId,
					registeredAt: row.registered_at,
					checkedInAt: row.last_seen_at,
				};
			}
		} catch (error) {
			const failure = toHubError(error);
			lastError = NOT_REGISTERED.has(failure.code)
				? undefined
				: failure.message;
		}
		if (context.signal.aborted || Date.now() + WAIT_POLL_MS > until) break;
		await pause(WAIT_POLL_MS, context.signal);
	}
	return {
		state: "waiting",
		deviceId: wait.deviceId,
		...(lastError ? { lastError } : {}),
		hint: `The device has not connected yet. Check that the commands ran on it (outbound HTTPS to the hub, correct clock), then call wait again. Waited ${plural(wait.waitSeconds, "second")}.`,
	};
}

const setup: LocalMcpUiHandler = (args, context) => {
	const action = parseSetupAction(args);
	if (action === "options") return options(args, context);
	if (action === "create") return create(args, context);
	return waitForDevice(args, context);
};

export const setupHandlers: Readonly<Record<string, LocalMcpUiHandler>> = {
	"devices.setup": setup,
};
