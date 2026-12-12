"use client";

import {
	DeployDriver,
	type DeployDriverRequest,
} from "@flow-like/flow-like-ui/components/settings/devices/deploy/deploy-driver";
import { UnlockSheet } from "@flow-like/flow-like-ui/components/settings/devices/overlays/unlock-sheet";
import { ConfirmProvider } from "@flow-like/flow-like-ui/components/settings/devices/primitives/confirm-sheet";
import { devicesHref } from "@flow-like/flow-like-ui/components/settings/devices/routing/devices-href";
import { MemoryDevicesRoute } from "@flow-like/flow-like-ui/components/settings/devices/routing/use-devices-route";
import {
	DeviceWorkspaceProvider,
	type WorkspaceGate,
	useDeviceWorkspace,
} from "@flow-like/flow-like-ui/components/settings/devices/workspace/device-workspace-provider";
import type {
	DevicesRoute,
	DevicesScope,
} from "@flow-like/flow-like-ui/lib/device-management/model/types";
import { useRouter } from "next/navigation";
import { type ComponentType, useCallback, useEffect } from "react";
import {
	type HostedJob,
	rejectHostedJobs,
	useHostedJobs,
} from "../lib/local-mcp-ui/hosted-jobs";
import { showMainWindow } from "../lib/local-mcp-ui/main-window";
import { SetupJob } from "./local-mcp-setup-job";

const ACCOUNT_SCOPE: DevicesScope = { kind: "account" };

interface JobProps {
	readonly job: HostedJob;
}

function errorOf(error: unknown): Error {
	return error instanceof Error ? error : new Error(String(error));
}

/** Settles once the account's device workspace exists, so handlers outside React can use it. */
function WorkspaceJob({ job }: JobProps) {
	const workspace = useDeviceWorkspace();
	useEffect(() => {
		job.resolve(workspace.scopeKey);
	}, [job, workspace]);
	return null;
}

function DeployJob({ job }: JobProps) {
	const onReport = useCallback((report: unknown) => job.resolve(report), [job]);
	const onError = useCallback((error: Error) => job.reject(error), [job]);
	return (
		<DeployDriver
			request={job.input as DeployDriverRequest}
			onReport={onReport}
			onError={onError}
		/>
	);
}

/** The device's unlock sheet, opened for an agent: the person types the password here, never the agent. */
function UnlockJob({ job }: JobProps) {
	const workspace = useDeviceWorkspace();
	const router = useRouter();
	const { deviceId } = job.input as { deviceId: string };
	useEffect(() => {
		void showMainWindow();
	}, []);
	const onClose = useCallback(
		() => job.resolve({ keyState: workspace.keys.snapshot(deviceId).state }),
		[job, workspace, deviceId],
	);
	const onNavigate = useCallback(
		(route: DevicesRoute) => {
			onClose();
			router.push(devicesHref(route, ACCOUNT_SCOPE));
		},
		[onClose, router],
	);
	return (
		<UnlockSheet
			deviceId={deviceId}
			connectLive
			scope={ACCOUNT_SCOPE}
			onNavigate={onNavigate}
			onClose={onClose}
		/>
	);
}

const RENDERERS: Readonly<Record<string, ComponentType<JobProps>>> = {
	"devices.workspace": WorkspaceJob,
	"devices.deploy": DeployJob,
	"devices.unlock": UnlockJob,
	"devices.setup": SetupJob,
};

const GATE_MESSAGES: Readonly<
	Record<Exclude<WorkspaceGate["kind"], "loading">, string>
> = {
	signed_out:
		"Devices need a signed-in account. Sign in to Flow-Like, then retry.",
	profile_unavailable:
		"The Flow-Like profile for devices could not be loaded. Check the connection to the hub, then retry.",
};

function GateFailure({ gate }: Readonly<{ gate: WorkspaceGate }>) {
	useEffect(() => {
		if (gate.kind !== "loading")
			rejectHostedJobs(new Error(GATE_MESSAGES[gate.kind]));
	}, [gate]);
	return null;
}

function UnknownJob({ job }: JobProps) {
	useEffect(() => {
		job.reject(
			errorOf(
				`This Flow-Like window cannot run '${job.kind}'. Update the desktop app.`,
			),
		);
	}, [job]);
	return null;
}

const renderGate = (gate: WorkspaceGate) => <GateFailure gate={gate} />;

/**
 * Mounted by the local MCP bridge in the main window. While agent jobs are open it holds the
 * device workspace and renders one component per job; with none it renders nothing.
 */
export function LocalMcpHost() {
	const jobs = useHostedJobs();
	if (!jobs.length) return null;
	return (
		<MemoryDevicesRoute>
			<DeviceWorkspaceProvider renderGate={renderGate}>
				<ConfirmProvider>
					{jobs.map((job) => {
						const Job = RENDERERS[job.kind] ?? UnknownJob;
						return <Job key={job.id} job={job} />;
					})}
				</ConfirmProvider>
			</DeviceWorkspaceProvider>
		</MemoryDevicesRoute>
	);
}
