import { describe, expect, test } from "bun:test";
import type { IBoard } from "../schema/flow/board";
import {
	ICommandType,
	type IGenericCommand,
} from "../schema/flow/board/commands/generic-command";
import {
	type INode,
	IPinType,
	IValueType,
	IVariableType,
} from "../schema/flow/node";
import { scatteredBoard } from "./board-fixtures";
import { planLayoutOffThread } from "./layout-client";
import {
	type LayoutJob,
	runLayoutJob,
	sameLayoutInput,
	slimBoardForLayout,
} from "./layout-job";
import { GraphBuilder } from "./test-fixtures";

function reroute(id: string): INode {
	return {
		id,
		name: "reroute",
		friendly_name: "Reroute",
		category: "Control",
		description: "Keeps a wire tidy",
		coordinates: [0, 0, 0],
		start: false,
		event_callback: false,
		fn_refs: null,
		pins: Object.fromEntries(
			["route_in", "route_out"].map((name, index) => [
				`${id}:${name}`,
				{
					id: `${id}:${name}`,
					name,
					friendly_name: name,
					description: "",
					pin_type: index ? IPinType.Output : IPinType.Input,
					data_type: IVariableType.Generic,
					value_type: IValueType.Normal,
					index: 1,
					connected_to: [],
					depends_on: [],
				},
			]),
		),
	};
}

/** The scattered board, with heavy fields a real board carries and one generated reroute. */
function heavyBoard(): IBoard {
	const board = scatteredBoard();
	const wire = reroute("rr");
	wire.auto_reroute = true;
	wire.coordinates = [-300, -500, 0];
	const source = board.nodes.value.pins["value:out-0"];
	const target = board.nodes.a.pins["a:in-0"];
	source.connected_to = ["rr:route_in"];
	wire.pins["rr:route_in"].depends_on = ["value:out-0"];
	wire.pins["rr:route_out"].connected_to = ["a:in-0"];
	target.depends_on = ["rr:route_out"];
	board.nodes.rr = wire;
	for (const node of Object.values(board.nodes)) {
		if (node.id === "rr") continue;
		node.description = "x".repeat(2_000);
		for (const pin of Object.values(node.pins)) {
			pin.default_value = Array.from({ length: 4_096 }, (_, i) => i % 256);
			pin.description = "y".repeat(500);
		}
	}
	board.variables = { v: { id: "v" } } as unknown as IBoard["variables"];
	board.refs = { schema: "z".repeat(10_000) };
	return board;
}

/** A data wire that skips two nodes in a row, so the routed style has to add reroutes. */
function bypassBoard(): IBoard {
	const graph = new GraphBuilder();
	graph.exec("start", { execIn: false, start: true, dataOuts: 1 });
	graph.exec("a", { dataIns: 1, dataOuts: 1 });
	graph.exec("b", { dataIns: 1, dataOuts: 1 });
	graph.exec("c", { dataIns: 2 });
	graph.execLink("start", "a");
	graph.execLink("a", "b");
	graph.execLink("b", "c");
	graph.dataLink("start", "a");
	graph.dataLink("a", "b");
	graph.dataLink("b", "c");
	graph.dataLink("start", "c", 0, 1);
	return {
		nodes: Object.fromEntries(graph.nodes),
		layers: {},
		comments: {},
	} as unknown as IBoard;
}

/** AddNode mints fresh ids, so compare plans with the minted ids replaced in order. */
function normalized(commands: IGenericCommand[]): unknown {
	const minted = new Map<string, string>();
	for (const command of commands) {
		if (command.command_type !== ICommandType.AddNode) continue;
		const node = (command as unknown as { node: INode }).node;
		minted.set(node.id, `node-${minted.size}`);
		for (const pin of Object.values(node.pins))
			minted.set(pin.id, `pin-${minted.size}`);
	}
	let json = JSON.stringify(commands);
	for (const [id, alias] of minted) json = json.replaceAll(id, alias);
	return JSON.parse(json);
}

const jobs = (board: IBoard): LayoutJob[] => [
	{ scope: "board", board, style: "compact", options: {} },
	{
		scope: "board",
		board,
		style: "routed",
		options: { reroute: reroute("template") },
	},
	{
		scope: "layer",
		board,
		style: "compact",
		canvas: undefined,
		options: { only: new Set(["start", "a", "b"]) },
	},
	{ scope: "layer", board, style: "compact", canvas: "L", options: {} },
];

describe("slimBoardForLayout", () => {
	test("drops what the layout never reads", () => {
		const board = heavyBoard();
		const slim = slimBoardForLayout(board);
		const pin = slim.nodes.a.pins["a:in-0"];
		expect(pin.default_value).toBeUndefined();
		expect(pin.description).toBe("");
		expect(slim.nodes.a.description).toBe("");
		expect(slim.variables).toBeUndefined();
		expect(slim.refs).toBeUndefined();
		expect(JSON.stringify(slim).length).toBeLessThan(
			JSON.stringify(board).length / 20,
		);
	});

	test("keeps reroutes whole, because removing one carries the node for undo", () => {
		const board = heavyBoard();
		expect(slimBoardForLayout(board).nodes.rr).toBe(board.nodes.rr);
	});

	test("plans exactly what the full board plans", () => {
		const board = heavyBoard();
		const slim = slimBoardForLayout(board);
		const full = jobs(board);
		const sliced = jobs(slim);
		for (const [index, job] of full.entries())
			expect(normalized(runLayoutJob(sliced[index]))).toEqual(
				normalized(runLayoutJob(job)),
			);
		const compact = runLayoutJob(full[0]);
		const removed = compact.find(
			(command) => command.command_type === ICommandType.RemoveNode,
		) as unknown as { node: INode } | undefined;
		expect(removed?.node.id).toBe("rr");
		expect(removed?.node.description).toBe("Keeps a wire tidy");
	});
});

describe("sameLayoutInput", () => {
	test("accepts a new snapshot that kept every entry", () => {
		const board = scatteredBoard();
		expect(sameLayoutInput(board, board)).toBe(true);
		expect(
			sameLayoutInput(board, {
				...board,
				nodes: { ...board.nodes },
				layers: { ...board.layers },
				comments: { ...board.comments },
			}),
		).toBe(true);
	});

	test("rejects a snapshot where anything the layout reads changed", () => {
		const board = scatteredBoard();
		const { b: _, ...withoutB } = board.nodes;
		const changes: Array<Partial<IBoard>> = [
			{ nodes: { ...board.nodes, a: { ...board.nodes.a } } },
			{ nodes: withoutB },
			{ nodes: { ...board.nodes, extra: board.nodes.a } },
			{ layers: { ...board.layers, L: { ...board.layers.L } } },
			{ comments: {} },
		];
		for (const change of changes)
			expect(sameLayoutInput(board, { ...board, ...change })).toBe(false);
		expect(sameLayoutInput(board, undefined)).toBe(false);
	});
});

describe("layout worker", () => {
	test("plans in the worker exactly what the main thread plans", async () => {
		const board = heavyBoard();
		for (const job of jobs(board))
			expect(normalized(await planLayoutOffThread(job))).toEqual(
				normalized(runLayoutJob(job)),
			);
	});

	test("adds reroutes in the worker like on the main thread", async () => {
		const job: LayoutJob = {
			scope: "board",
			board: bypassBoard(),
			style: "routed",
			options: { reroute: reroute("template") },
		};
		const commands = await planLayoutOffThread(job);
		expect(
			commands.some((command) => command.command_type === ICommandType.AddNode),
		).toBe(true);
		expect(normalized(commands)).toEqual(normalized(runLayoutJob(job)));
	});

	test("reports a planning error instead of hanging", async () => {
		await expect(
			planLayoutOffThread({
				scope: "board",
				board: bypassBoard(),
				style: "routed",
				options: {},
			}),
		).rejects.toThrow("The reroute node is missing its routing pins.");
	});
});
