import {
	connectionCount,
	entryPointNodes,
	layerCounts,
	totalBoardNodeCount,
	variableCounts,
	wasmPackages,
} from "@flow-like/flow-like-ui/lib/board-metrics";
import type {
	IBoard,
	INode,
} from "@flow-like/flow-like-ui/lib/schema/flow/board";
import { describe, expect, it } from "vitest";

function node(id: string, overrides: Partial<INode> = {}): INode {
	return {
		category: "test",
		description: "",
		friendly_name: id,
		id,
		name: id,
		pins: {},
		...overrides,
	} as INode;
}

function board(overrides: Partial<IBoard> = {}): IBoard {
	return {
		comments: {},
		created_at: { nanos_since_epoch: 0, secs_since_epoch: 0 },
		description: "",
		id: "board",
		layers: {},
		log_level: "Debug",
		execution_mode: "Hybrid",
		name: "Board",
		nodes: {},
		refs: {},
		stage: "Dev",
		updated_at: { nanos_since_epoch: 0, secs_since_epoch: 0 },
		variables: {},
		version: [1, 0, 0],
		viewport: [0, 0, 1],
		page_ids: [],
		...overrides,
	} as IBoard;
}

describe("entryPointNodes", () => {
	it("returns only nodes marked as a start", () => {
		const entries = entryPointNodes(
			board({
				nodes: {
					a: node("a", { start: true }),
					b: node("b"),
					c: node("c", { start: false }),
				},
			}),
		);
		expect(entries.map((entry) => entry.id)).toEqual(["a"]);
	});
});

describe("connectionCount", () => {
	it("halves the pin references because both ends list the edge", () => {
		expect(
			connectionCount(
				board({
					nodes: {
						a: node("a", { pins: { out: { connected_to: ["p1"] } } as never }),
						b: node("b", { pins: { in: { connected_to: ["p0"] } } as never }),
					},
				}),
			),
		).toBe(1);
	});
});

describe("totalBoardNodeCount", () => {
	it("unions layer nodes without double counting", () => {
		expect(
			totalBoardNodeCount(
				board({
					nodes: { a: node("a"), b: node("b") },
					layers: {
						l: { id: "l", nodes: { b: node("b"), c: node("c") } } as never,
					},
				}),
			),
		).toBe(3);
	});
});

describe("wasmPackages", () => {
	it("collects packages and permissions from layers as well as the root", () => {
		const usage = wasmPackages(
			board({
				nodes: {
					a: node("a", {
						wasm: { package_id: "pdf-tools", permissions: ["storage:read"] },
					} as never),
				},
				layers: {
					l: {
						id: "l",
						nodes: {
							b: node("b", {
								wasm: {
									package_id: "html-extract",
									permissions: ["network:http"],
								},
							} as never),
						},
					} as never,
				},
			}),
		);
		expect(usage.packageIds).toEqual(["html-extract", "pdf-tools"]);
		expect(usage.permissions).toEqual(["network:http", "storage:read"]);
	});
});

describe("variableCounts", () => {
	it("counts secrets and anything a run will prompt for", () => {
		expect(
			variableCounts(
				board({
					variables: {
						a: { id: "a", secret: true } as never,
						b: { id: "b", secret: false, runtime_configured: true } as never,
						c: { id: "c", secret: false } as never,
					},
				}),
			),
		).toEqual({ total: 3, secret: 1, promptedAtRuntime: 2 });
	});
});

describe("layerCounts", () => {
	it("counts layers by type", () => {
		const counts = layerCounts(
			board({
				layers: {
					a: { id: "a", type: "Function" } as never,
					b: { id: "b", type: "Function" } as never,
					c: { id: "c", type: "Macro" } as never,
				},
			}),
		);
		expect(counts.total).toBe(3);
		expect(counts.Function).toBe(2);
		expect(counts.Macro).toBe(1);
	});
});
