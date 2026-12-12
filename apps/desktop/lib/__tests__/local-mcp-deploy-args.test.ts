import { describe, expect, it } from "bun:test";
import {
	DEFAULT_SETTLE_SECONDS,
	MAX_WAIT_SECONDS,
	parseDeployArgs,
	parseDraftPatch,
	parseRunArgs,
	parseTargetPatches,
} from "../local-mcp-ui/deploy-args";

describe("deploy MCP arguments", () => {
	it("builds the wizard's route for an app scope", () => {
		const { request, waitSeconds } = parseDeployArgs({
			action: "plan",
			app_id: "app1",
			device_ids: ["d1", "d1", "d2"],
			mode: "update",
		});
		expect(request.route).toEqual({
			screen: "deploy",
			deviceIds: ["d1", "d2"],
			appId: "app1",
			mode: "update",
		});
		expect(request.scope).toEqual({ kind: "app", appId: "app1" });
		expect(request.settleMs).toBe(DEFAULT_SETTLE_SECONDS * 1000);
		expect(waitSeconds).toBe(60);
	});

	it("needs devices, a known action and one device for one service", () => {
		expect(() => parseDeployArgs({ action: "plan", app_id: "a" })).toThrow(
			"device_ids",
		);
		expect(() =>
			parseDeployArgs({ action: "ship", app_id: "a", device_ids: ["d"] }),
		).toThrow("action");
		expect(() =>
			parseDeployArgs({
				action: "plan",
				app_id: "a",
				device_ids: ["d1", "d2"],
				service_id: "s",
			}),
		).toThrow("exactly one device");
		expect(
			parseDeployArgs({
				action: "plan",
				app_id: "a",
				targets: { d1: { serveBoth: [] } },
			}).request.route.deviceIds,
		).toEqual([]);
	});

	it("takes only settable draft fields with their types", () => {
		expect(
			parseDraftPatch({
				events: ["e1"],
				vars: { V: "1" },
				order: "one",
				start: false,
				spending: null,
			}),
		).toEqual({
			events: ["e1"],
			vars: { V: "1" },
			order: "one",
			start: false,
			spending: null,
		});
		expect(() => parseDraftPatch({ deploymentId: "x" })).toThrow(
			"cannot be set",
		);
		expect(() => parseDraftPatch({ edited: ["x"] })).toThrow("cannot be set");
		expect(() => parseDraftPatch({ order: "sometimes" })).toThrow("one of");
		expect(() => parseDraftPatch({ vars: { V: 1 } })).toThrow("string values");
		expect(() => parseDraftPatch({ endpoint: "x" })).toThrow("object");
	});

	it("checks per-device patches", () => {
		expect(
			parseTargetPatches({
				d1: { over: { acknowledged: ["once_soon"], secrets: { S: "x" } } },
			}),
		).toEqual({
			d1: { over: { acknowledged: ["once_soon"], secrets: { S: "x" } } },
		});
		expect(() => parseTargetPatches({ d1: { deviceId: "d2" } })).toThrow(
			"cannot be set",
		);
		expect(() =>
			parseTargetPatches({ d1: { over: { password: "x" } } }),
		).toThrow("cannot be set");
		expect(() => parseTargetPatches({ "bad id": {} })).toThrow();
	});

	it("bounds waits and parses run actions", () => {
		expect(
			parseDeployArgs({
				action: "deploy",
				app_id: "a",
				device_ids: ["d"],
				wait_seconds: 9999,
				settle_seconds: 9999,
				timings: { stabilize_seconds: 5, deadline_seconds: 30 },
			}),
		).toMatchObject({
			waitSeconds: MAX_WAIT_SECONDS,
			request: {
				settleMs: 60_000,
				timings: { stabilizeSeconds: 5, deadlineSeconds: 30 },
			},
		});
		expect(parseRunArgs({ action: "status", deployment_id: "dep-1" })).toEqual({
			action: "status",
			deploymentId: "dep-1",
			waitSeconds: 0,
		});
		expect(() =>
			parseRunArgs({ action: "retry", deployment_id: "dep-1" }),
		).toThrow("target");
	});
});
