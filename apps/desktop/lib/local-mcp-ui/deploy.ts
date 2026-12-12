import type { DeployDriverReport } from "@flow-like/flow-like-ui/components/settings/devices/deploy/deploy-driver";
import {
	type KnownDeployRun,
	knownDeployRun,
} from "@flow-like/flow-like-ui/components/settings/devices/deploy/use-deploy-run";
import type { DeployRunState } from "@flow-like/flow-like-ui/lib/device-management/model/deploy-run";
import type { DeviceWorkspace } from "@flow-like/flow-like-ui/lib/device-management/workspace/types";
import { parseDeployArgs, parseRunArgs } from "./deploy-args";
import { identifier } from "./device-args";
import { ensureDeviceWorkspace } from "./device-workspace";
import type { LocalMcpUiContext, LocalMcpUiHandler } from "./handlers";
import { runHostedJob } from "./hosted-jobs";

const BLOCKED_HINT =
	"Nothing was sent. Fix what blockers, issues and reviewBlocker name (draft fields, per-device targets, acknowledgements, values), then call deploy again with the same choices. A locked device: device_control unlock.";
const PLANNED_HINT =
	"Change choices with draft (fields as in this draft) and targets (per device: choices, serveBoth, over), then plan again or deploy.";

function runRows(state: DeployRunState) {
	return state.rows.map((row) => ({
		target: row.target,
		deviceId: row.deviceId,
		serviceId: row.serviceId ?? null,
		state: row.state,
		phase: row.phases[row.phase] ?? "done",
		phases: row.phases,
		error: row.error ?? null,
		blocked: row.blocked ?? null,
		progress: row.progress ?? null,
	}));
}

/** The run as the agent reads it; access tokens of new endpoints are handed out once and then forgotten, as the wizard's result does. */
function runSummary(run: KnownDeployRun) {
	const state = run.state();
	if (!state) return { status: "not_started" };
	const tokens: Record<string, string> = {};
	const details = Object.fromEntries(
		Object.entries(run.details()).map(([target, detail]) => {
			const { token, models, ...rest } = detail;
			if (token) tokens[target] = token;
			return [target, { ...rest, modelFiles: models?.length ?? 0 }];
		}),
	);
	const handed = Object.keys(tokens);
	if (handed.length) run.forgetTokens(handed);
	return {
		status: state.status,
		stopped: state.stopped,
		holdBy: state.holdBy,
		shared: state.shared,
		startedAt: state.startedAt ?? null,
		finishedAt: state.finishedAt ?? null,
		rows: runRows(state),
		details,
		...(handed.length
			? {
					accessTokens: tokens,
					accessTokensNote:
						"Shown once: Flow-Like forgets these endpoint tokens now. Store them where the caller needs them.",
				}
			: {}),
	};
}

const RESTING = new Set<DeployRunState["status"]>(["finished", "held"]);

/** Resolves when the run finished or waits for a decision, after `seconds`, or when the call's deadline passes. */
function untilResting(
	run: KnownDeployRun,
	seconds: number,
	signal: AbortSignal,
): Promise<void> {
	return new Promise((resolve) => {
		const resting = () => {
			const status = run.state()?.status;
			return !!status && RESTING.has(status);
		};
		if (!seconds || resting() || signal.aborted) {
			resolve();
			return;
		}
		const stop = () => {
			clearTimeout(timer);
			unsubscribe();
			signal.removeEventListener("abort", stop);
			resolve();
		};
		const timer = setTimeout(stop, seconds * 1000);
		const unsubscribe = run.subscribe(() => {
			if (resting()) stop();
		});
		signal.addEventListener("abort", stop, { once: true });
	});
}

function requireRun(workspace: DeviceWorkspace, deploymentId: string) {
	const run = knownDeployRun(workspace, deploymentId);
	if (!run)
		throw new Error(
			`No deploy ${deploymentId} is known in this Flow-Like window (it was started before the app restarted, or never). Check the devices with device_control inspect.`,
		);
	return run;
}

const deploy: LocalMcpUiHandler = async (args, context) => {
	const { request, waitSeconds } = parseDeployArgs(args);
	const workspace = await ensureDeviceWorkspace(context.signal);
	const report = await runHostedJob<DeployDriverReport>(
		"devices.deploy",
		request,
		context.signal,
	);
	if (report.status === "planned") return { ...report, hint: PLANNED_HINT };
	if (report.status === "blocked") return { ...report, hint: BLOCKED_HINT };
	const run = requireRun(workspace, report.deploymentId);
	await untilResting(run, waitSeconds, context.signal);
	const summary = runSummary(run);
	return {
		...report,
		run: summary,
		...(RESTING.has(summary.status as DeployRunState["status"])
			? {}
			: {
					hint: "Still running. Follow it with deploy_status (deployment_id).",
				}),
	};
};

const deployRun: LocalMcpUiHandler = async (args, context) => {
	const { action, deploymentId, target, waitSeconds } = parseRunArgs(args);
	const workspace = await ensureDeviceWorkspace(context.signal);
	const run = requireRun(workspace, deploymentId);
	if (action === "stop") run.stop();
	else if (action === "resume") run.resume();
	else if (action === "retry" && target) run.retry(target);
	else if (action === "skip" && target) run.skip(target);
	await untilResting(run, waitSeconds, context.signal);
	return { deploymentId, ...runSummary(run) };
};

function waitForUnlock(
	workspace: DeviceWorkspace,
	deviceId: string,
	context: LocalMcpUiContext,
) {
	return runHostedJob<{ keyState: string }>(
		"devices.unlock",
		{ deviceId },
		context.signal,
	).then(() => ({
		deviceId,
		keyState: workspace.keys.snapshot(deviceId).state,
	}));
}

const unlock: LocalMcpUiHandler = async (args, context) => {
	const deviceId = identifier(args, "device_id");
	const workspace = await ensureDeviceWorkspace(context.signal);
	const state = workspace.keys.snapshot(deviceId).state;
	if (state === "unlocked") return { deviceId, keyState: state };
	return waitForUnlock(workspace, deviceId, context);
};

export const deployHandlers: Readonly<Record<string, LocalMcpUiHandler>> = {
	"devices.deploy": deploy,
	"devices.deploy_run": deployRun,
	"devices.unlock": unlock,
};
