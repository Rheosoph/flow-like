import { describe, expect, it } from "bun:test";
import {
	parseLifecycleArgs,
	parseLogsArgs,
	parsePage,
	parseRunEventArgs,
} from "../local-mcp-ui/device-args";

describe("device MCP arguments", () => {
	it("rejects malformed identifiers", () => {
		expect(() => parseLogsArgs({ placement_id: "a b", run_id: "r1" })).toThrow(
			"placement_id",
		);
		expect(
			parseLogsArgs({ placement_id: "p1", run_id: "r1", min_level: 2 }),
		).toMatchObject({ placementId: "p1", runId: "r1", minLevel: 2 });
	});

	it("bounds paging", () => {
		expect(parsePage({ offset: 5, limit: 20 }, 50)).toEqual({
			offset: 5,
			limit: 20,
		});
		expect(() => parsePage({ limit: 51 }, 50)).toThrow("limit");
		expect(() => parsePage({ offset: -1 }, 50)).toThrow("offset");
	});

	it("limits run payloads", () => {
		const base = { device_id: "d", placement_id: "p", event_id: "e" };
		expect(parseRunEventArgs({ ...base, payload: { a: 1 } }).payload).toEqual({
			a: 1,
		});
		const many = Object.fromEntries(
			Array.from({ length: 65 }, (_, index) => [`k${index}`, 1]),
		);
		expect(() => parseRunEventArgs({ ...base, payload: many })).toThrow("64");
		expect(() =>
			parseRunEventArgs({ ...base, payload: { a: "x".repeat(13_000) } }),
		).toThrow("12288");
		expect(() => parseRunEventArgs({ ...base, payload: [1] })).toThrow(
			"object",
		);
	});

	it("requires expected_revision for remove", () => {
		const base = { device_id: "d", placement_id: "p" };
		expect(() => parseLifecycleArgs(base, "remove")).toThrow(
			"expected_revision",
		);
		expect(
			parseLifecycleArgs({ ...base, expected_revision: 4 }, "remove")
				.expectedRevision,
		).toBe(4);
		expect(() =>
			parseLogsArgs({ placement_id: "p", run_id: "r", limit: 51 }),
		).toThrow("limit");
	});

	it("requires replicas only for scale", () => {
		const base = { device_id: "d", placement_id: "p" };
		expect(() => parseLifecycleArgs(base, "scale")).toThrow("replicas");
		expect(parseLifecycleArgs({ ...base, replicas: 3 }, "scale").replicas).toBe(
			3,
		);
		expect(parseLifecycleArgs({ ...base, replicas: 3 }, "stop").replicas).toBe(
			undefined,
		);
	});
});
