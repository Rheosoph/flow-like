import { currentDeviceWorkspace } from "@flow-like/flow-like-ui/lib/device-management/workspace/registry";
import type { DeviceWorkspace } from "@flow-like/flow-like-ui/lib/device-management/workspace/types";
import { runHostedJob } from "./hosted-jobs";

/** The account's device workspace; mounts one in the main window when none is open yet. */
export async function ensureDeviceWorkspace(
	signal: AbortSignal,
): Promise<DeviceWorkspace> {
	const open = currentDeviceWorkspace();
	if (open) return open;
	await runHostedJob("devices.workspace", null, signal);
	const workspace = currentDeviceWorkspace();
	if (!workspace)
		throw new Error(
			"The device workspace did not open. Sign in to Flow-Like, then retry.",
		);
	return workspace;
}
