import { describe, expect, test } from "bun:test";
import { type IBoard, ILayerType } from "../schema/flow/board";
import {
	ICommandType,
	type IGenericCommand,
} from "../schema/flow/board/commands/generic-command";
import type { IMoveNode } from "../schema/flow/board/commands/move-node";
import { IPinType } from "../schema/flow/node";
import { planBoardLayout, planCanvasLayout } from "./board";
import { layer, scatteredBoard } from "./board-fixtures";
import { boardCanvases, buildPinCache, collectCanvas } from "./canvas";

function shiftSubtree(board: IBoard, layerId: string, offset: number[]) {
	const shift = (coordinates: number[]) =>
		coordinates.map((value, index) => value + (offset[index] ?? 0));
	for (const node of Object.values(board.nodes))
		if (node.layer === layerId && node.coordinates)
			node.coordinates = shift(node.coordinates);
	for (const note of Object.values(board.comments))
		if (note.layer === layerId) note.coordinates = shift(note.coordinates);
	for (const child of Object.values(board.layers)) {
		if (child.parent_id !== layerId) continue;
		child.coordinates = shift(child.coordinates);
		shiftSubtree(board, child.id, offset);
	}
}

/** What `MoveNodeCommand::execute` does in packages/core/runtime: a layer drags its subtree along. */
function applyOnBackend(board: IBoard, commands: IGenericCommand[]): IBoard {
	const next = structuredClone(board);
	for (const command of commands) {
		expect(command.command_type).toBe(ICommandType.MoveNode);
		const { node_id: id, to_coordinates: to } = command as IMoveNode;
		if (id.endsWith("-input")) {
			next.layers[id.slice(0, -"-input".length)].in_coordinates = to;
			continue;
		}
		if (id.endsWith("-return")) {
			next.layers[id.slice(0, -"-return".length)].out_coordinates = to;
			continue;
		}
		const movedLayer = next.layers[id];
		if (movedLayer) {
			const offset = to.map(
				(value, index) => value - (movedLayer.coordinates[index] ?? 0),
			);
			movedLayer.coordinates = to;
			shiftSubtree(next, id, offset);
			continue;
		}
		const note = next.comments[id];
		if (note) {
			note.coordinates = to;
			continue;
		}
		next.nodes[id].coordinates = to;
	}
	return next;
}

const movedIds = (commands: IGenericCommand[]) =>
	new Set(commands.map((command) => (command as IMoveNode).node_id));

describe("boardCanvases", () => {
	test("puts the root first and every layer after its parent", () => {
		expect(boardCanvases(scatteredBoard())).toEqual([
			undefined,
			"F",
			"L",
			"X",
			"M",
		]);
	});

	test("terminates on a parent cycle", () => {
		const board = {
			nodes: {},
			comments: {},
			layers: {
				A: layer("A", ILayerType.Collapsed, { parent: "B" }),
				B: layer("B", ILayerType.Collapsed, { parent: "A" }),
			},
		} as unknown as IBoard;
		expect(boardCanvases(board).sort()).toEqual(["A", "B", undefined]);
	});
});

describe("collectCanvas", () => {
	test("draws functions and modules only from inside, and modules without boundary nodes", () => {
		const board = scatteredBoard();
		const root = collectCanvas(board, undefined);
		expect(root.layerEntities.map((entity) => entity.id)).toEqual(["L"]);
		expect(root.layerNodes.map((node) => node.id).sort()).toEqual([
			"a",
			"b",
			"start",
			"value",
		]);

		const inside = collectCanvas(board, "L");
		expect(inside.layerNodes.map((node) => node.id).sort()).toEqual([
			"L-input",
			"l1",
			"l2",
			"l3",
		]);
		expect(inside.layerEntities.map((entity) => entity.id)).toEqual(["M"]);
		expect(inside.comments.map((note) => note.id)).toEqual(["note"]);

		expect(
			collectCanvas(board, "X")
				.layerNodes.map((node) => node.id)
				.sort(),
		).toEqual(["x1", "x2"]);
	});

	test("shifts what a moved chip carries, but not its boundary nodes", () => {
		const inside = collectCanvas(scatteredBoard(), "L", [10, -20]);
		const byId = new Map(inside.layerNodes.map((node) => [node.id, node]));
		expect(byId.get("l1")?.coordinates).toEqual([810, 780, 0]);
		expect(byId.get("L-input")?.coordinates).toEqual([-200, 0, 0]);
		expect(inside.layerEntities[0].coordinates).toEqual([-890, 1180, 0]);
		expect([inside.comments[0].x, inside.comments[0].y]).toEqual([820, 770]);
	});
});

describe("buildPinCache", () => {
	test("hands a bridged pin to the chip outside and the boundary node inside", () => {
		const board = scatteredBoard();
		const [outsidePin, outsideOwner, outsideVisible] =
			buildPinCache(board, undefined).get("L:in") ?? [];
		expect(outsidePin?.pin_type).toBe(IPinType.Input);
		expect(outsideOwner?.id).toBe("L");
		expect(outsideVisible).toBe(true);

		const [insidePin, insideOwner] =
			buildPinCache(board, "L").get("L:in") ?? [];
		expect(insidePin?.pin_type).toBe(IPinType.Output);
		expect(insideOwner?.id).toBe("L");

		const [, , hiddenVisible] =
			buildPinCache(board, undefined).get("l1:exec-in") ?? [];
		expect(hiddenVisible).toBe(false);
	});
});

describe("planBoardLayout", () => {
	test("lays out every canvas in one batch", () => {
		const board = scatteredBoard();
		const { commands, changedCanvases } = planBoardLayout(board, "compact");
		const moved = movedIds(commands);
		for (const id of ["a", "b", "l1", "l2", "m1", "m2", "f1", "f2", "x1"])
			expect(moved.has(id)).toBe(true);
		expect(moved.has("L")).toBe(true);
		expect(moved.has("F")).toBe(false);
		expect(moved.has("X")).toBe(false);
		expect(moved.has("X-input")).toBe(false);
		expect(changedCanvases).toBe(5);
	});

	test("leaves every canvas laid out once a moved chip has dragged its inside along", () => {
		const board = scatteredBoard();
		const first = planBoardLayout(board, "compact");
		const laidOut = applyOnBackend(board, first.commands);
		expect(planBoardLayout(laidOut, "compact").commands).toEqual([]);
	});

	test("keeps a laid-out layer intact when only its chip moves", () => {
		const board = scatteredBoard();
		const laidOut = applyOnBackend(
			board,
			planBoardLayout(board, "compact").commands,
		);
		laidOut.layers.L.coordinates = [5000, -4000, 0];
		const plan = planBoardLayout(laidOut, "compact");
		expect(movedIds(plan.commands).has("L")).toBe(true);
		const result = applyOnBackend(laidOut, plan.commands);
		expect(planBoardLayout(result, "compact").commands).toEqual([]);
	});

	test("matches laying out each canvas from inside it", () => {
		const board = scatteredBoard();
		const laidOut = applyOnBackend(
			board,
			planBoardLayout(board, "compact").commands,
		);
		for (const canvas of boardCanvases(laidOut))
			expect(planCanvasLayout(laidOut, canvas, "compact").commands).toEqual([]);
	});

	test("moves nothing on a board that is already laid out", () => {
		const board = scatteredBoard();
		const once = applyOnBackend(
			board,
			planBoardLayout(board, "compact").commands,
		);
		const twice = applyOnBackend(
			once,
			planBoardLayout(once, "compact").commands,
		);
		expect(twice).toEqual(once);
	});
});
