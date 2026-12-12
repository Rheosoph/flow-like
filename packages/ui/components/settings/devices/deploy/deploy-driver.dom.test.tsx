import { afterAll, afterEach, describe, expect, test } from "bun:test";
import type { DeployRoute } from "../../../../lib/device-management/model/types";
import { installDom } from "../testing/dom-harness";
import type { DeployDriverReport, DeployDriverRequest } from "./deploy-driver";

const dom = installDom();
const { mountDevices, cleanupDevices, preloadDevices } = await import(
	"../testing/mount-devices"
);
const { createFakeWorkspace } = await import("../testing/fake-workspace");
const { deployPrepareSeams } = await import("./use-deploy-prepare");
const { deployRunExtras } = await import("./use-deploy-run");
const { DeployDriver } = await import("./deploy-driver");
const { EDGE, VISITOR } = await import("./deploy-test-kit");
await preloadDevices();
const nativeExport = deployPrepareSeams.exportCommands;

afterEach(async () => {
	deployPrepareSeams.exportCommands = nativeExport;
	await cleanupDevices();
	await dom.cleanup();
	globalThis.sessionStorage.clear();
});
afterAll(dom.restore);

const ROUTE: DeployRoute = {
	screen: "deploy",
	appId: VISITOR,
	deviceIds: [EDGE],
	eventId: "evt_visitor_page",
	mode: "new",
};

function request(
	action: DeployDriverRequest["action"],
	extra: Partial<DeployDriverRequest> = {},
): DeployDriverRequest {
	return {
		route: ROUTE,
		scope: { kind: "app", appId: VISITOR },
		action,
		settleMs: 4_000,
		...extra,
	};
}

/** A desktop whose native export hands over one small online snapshot. */
async function desktopFake() {
	const fake = await createFakeWorkspace();
	const source = new TextEncoder().encode(
		JSON.stringify({ version: 1, project_id: VISITOR }),
	);
	deployPrepareSeams.exportCommands = async () => ({
		prepare: async (project) => ({
			export_id: "a0000000-0000-4000-8000-000000000000",
			project_id: project,
			source: "online",
			files: [
				{ path: `apps/${project}/online-source.json`, size: source.length },
			],
			assets: { bit_pins: [], package_pins: [] },
		}),
		read: async (_, _path, offset, length) =>
			source.slice(offset, offset + length).buffer,
		release: async () => {},
	});
	return fake;
}

async function drive(input: DeployDriverRequest) {
	const fake = await desktopFake();
	const finishBegin = fake.agent(EDGE).hold("artifact");
	let report: DeployDriverReport | undefined;
	let failure: Error | undefined;
	const view = await mountDevices(
		<DeployDriver
			request={input}
			onReport={(value) => {
				report = value;
			}}
			onError={(error) => {
				failure = error;
			}}
		/>,
		{ host: "app", search: `id=${VISITOR}`, fake, platform: "desktop" },
	);
	for (let round = 0; round < 200 && !report && !failure; round++) {
		await view.settle();
		await new Promise((resolve) => setTimeout(resolve, 20));
	}
	if (failure) throw failure;
	if (!report) throw new Error("The driver never reported");
	return { report, fake, view, finishBegin };
}

const applies = (fake: { api: { commands: unknown[][] } }) =>
	fake.api.commands.filter(([, type]) => type === "apply");

describe("DeployDriver", () => {
	test("plan reports the wizard's plan with the caller's partial approval merged, and changes nothing", async () => {
		const { report, fake } = await drive(
			request("plan", { draft: { approval: { ownerConsent: true } } as never }),
		);
		expect(report.status).toBe("planned");
		expect(report.settled).toBe(true);
		const draft = report.draft as {
			appId: string;
			approval: Record<string, unknown>;
			targets: { deviceId: string }[];
		};
		expect(draft.appId).toBe(VISITOR);
		expect(draft.targets.map((target) => target.deviceId)).toEqual([EDGE]);
		expect(draft.approval.ownerConsent).toBe(true);
		expect(typeof draft.approval.expiresAt).toBe("number");
		expect(typeof draft.approval.maxInstances).toBe("number");
		expect(Array.isArray(draft.approval.models)).toBe(true);
		expect(applies(fake)).toEqual([]);
		expect(deployRunExtras(report.deploymentId).prepared ?? null).toBeNull();
	});

	test("deploy without the owner's consent stops at the step that asks for it, before anything is prepared", async () => {
		const { report, fake } = await drive(request("deploy"));
		expect(report.status).toBe("blocked");
		expect(report.blockers).toEqual({
			access_cost: {
				text: "Confirm that these services may use the files of Visitor Check-in.",
			},
		});
		expect(report.preparation).toBeNull();
		expect(report.review).toBeUndefined();
		expect(applies(fake)).toEqual([]);
		expect(deployRunExtras(report.deploymentId).prepared ?? null).toBeNull();
	});

	test("a device's partial isolation change keeps the other limits, and its variables count as edited", async () => {
		const memoryBytes = 2 * 1024 ** 3;
		const { report } = await drive(
			request("plan", {
				targets: {
					[EDGE]: {
						over: {
							isolation: { memoryBytes } as never,
							vars: { GREETING: "hi" },
						},
					},
				},
			}),
		);
		const draft = report.draft as {
			edited: string[];
			targets: {
				deviceId: string;
				over: { isolation?: Record<string, unknown> };
			}[];
		};
		const isolation = draft.targets[0]?.over.isolation;
		expect(isolation?.memoryBytes).toBe(memoryBytes);
		expect(typeof isolation?.profile).toBe("string");
		expect(typeof isolation?.cpuMillis).toBe("number");
		expect(typeof isolation?.diskBytes).toBe("number");
		expect(draft.edited).toContain("GREETING");
	});

	test("deploy with consent and trust passes Review and starts the wizard's run toward Rollout", async () => {
		const { report, finishBegin } = await drive(
			request("deploy", {
				draft: { approval: { ownerConsent: true } } as never,
				targets: { [EDGE]: { over: { trustAgent: true } } },
			}),
		);
		expect(report.status).toBe("started");
		expect(report.settled).toBe(true);
		const review = report.review as { deviceId: string; problem: unknown }[];
		expect(review.map((item) => item.deviceId)).toEqual([EDGE]);
		expect(review.every((item) => item.problem === null)).toBe(true);
		const extras = deployRunExtras(report.deploymentId);
		expect(extras.prepared).toBeTruthy();
		expect(extras.route).toMatchObject({ step: "rollout", appId: VISITOR });
		finishBegin();
	});
});
