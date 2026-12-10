import { moveNodeCommand } from "../command/generic-command";
import type { IBoard, ILayer } from "../schema/flow/board";
import type { IGenericCommand } from "../schema/flow/board/commands/generic-command";
import type { INode, IPin } from "../schema/flow/node";
import {
	type CanvasId,
	type CanvasOffset,
	NO_OFFSET,
	boardCanvases,
	buildPinCache,
	canvasOf,
	collectCanvas,
} from "./canvas";
import { computeFlowLayoutDetailed } from "./index";
import { buildAutoRerouteCommands } from "./reroute-commands";
import type { AutoLayoutInput, LayoutBox, LayoutStyle } from "./types";

export interface CanvasLayoutOptions {
	nodeSizes?: AutoLayoutInput["nodeSizes"];
	pinOffsets?: AutoLayoutInput["pinOffsets"];
	edgePathType?: AutoLayoutInput["edgePathType"];
	/** Lays out only these nodes and keeps the result off `obstacles`. */
	only?: ReadonlySet<string>;
	obstacles?: readonly LayoutBox[];
	/** The catalog's reroute node, needed when the routed style adds reroutes. */
	reroute?: INode;
	pinCache?: ReadonlyMap<string, [IPin, INode | ILayer, boolean]>;
}

export interface CanvasLayoutPlan {
	commands: IGenericCommand[];
	/** Where each layer chip on this canvas ends up. */
	chipPositions: Map<string, [number, number]>;
}

/** Commands that lay out one canvas. Items already in place get no command. */
export function planCanvasLayout(
	board: IBoard,
	canvas: CanvasId,
	style: LayoutStyle,
	options: CanvasLayoutOptions = {},
	offset: CanvasOffset = NO_OFFSET,
): CanvasLayoutPlan {
	const { layerNodes, layerEntities, comments } = collectCanvas(
		board,
		canvas,
		offset,
	);
	const chipPositions = new Map<string, [number, number]>();
	if (layerNodes.length === 0 && layerEntities.length === 0)
		return { commands: [], chipPositions };

	const { positions, commentPositions, routing } = computeFlowLayoutDetailed(
		{
			layerNodes,
			layerEntities,
			boardLayers: board.layers,
			currentLayer: canvas,
			nodeSizes: options.nodeSizes,
			pinOffsets: style === "routed" ? options.pinOffsets : undefined,
			edgePathType: options.edgePathType,
			comments: options.only ? [] : comments,
			only: options.only,
			obstacles: options.obstacles,
		},
		style,
	);

	const commands: IGenericCommand[] = [];
	const move = (id: string, from: number[], to: [number, number]) => {
		if (from[0] === to[0] && from[1] === to[1]) return;
		commands.push(
			moveNodeCommand({
				node_id: id,
				from_coordinates: from,
				to_coordinates: [to[0], to[1], 0],
				current_layer: canvas,
			}),
		);
	};
	for (const node of layerNodes) {
		const to = positions.get(node.id);
		if (to) move(node.id, node.coordinates ?? [0, 0, 0], to);
	}
	for (const entity of layerEntities) {
		const to = positions.get(entity.id);
		if (!to) continue;
		chipPositions.set(entity.id, to);
		move(entity.id, entity.coordinates, to);
	}
	for (const comment of comments) {
		const to = commentPositions.get(comment.id);
		if (to) move(comment.id, [comment.x, comment.y, 0], to);
	}

	if (routing)
		commands.push(
			...buildAutoRerouteCommands({
				...routing,
				reroute: options.reroute,
				currentLayer: canvas,
				pinCache: options.pinCache ?? buildPinCache(board, canvas),
			}),
		);

	return { commands, chipPositions };
}

export interface BoardLayoutOptions {
	reroute?: INode;
	edgePathType?: AutoLayoutInput["edgePathType"];
	/** Rendered sizes of the canvas on screen. Every other canvas uses the renderer formula. */
	measured?: {
		canvas: CanvasId;
		nodeSizes?: AutoLayoutInput["nodeSizes"];
		pinOffsets?: AutoLayoutInput["pinOffsets"];
	};
}

export interface BoardLayoutPlan {
	commands: IGenericCommand[];
	/** Canvases that got at least one command. */
	changedCanvases: number;
}

/**
 * Lays out the root, every layer and every function as one batch, so one undo reverts it all.
 *
 * Moving a chip on the backend drags its whole subtree by the same offset. Canvases are therefore
 * planned parent-first, and each one is collected at the offset its chip moved by, so its commands
 * start from the coordinates the backend holds when they run. Measured sizes only apply to the
 * canvas they were measured on: a chip's handles share pin ids with the nodes inside it.
 */
export function planBoardLayout(
	board: IBoard,
	style: LayoutStyle,
	options: BoardLayoutOptions = {},
): BoardLayoutPlan {
	const offsets = new Map<string, CanvasOffset>();
	const offsetOf = (
		canvas: CanvasId,
		seen = new Set<string>(),
	): CanvasOffset => {
		if (!canvas || seen.has(canvas)) return NO_OFFSET;
		const own = offsets.get(canvas);
		if (own) return own;
		seen.add(canvas);
		const parent = canvasOf(board.layers?.[canvas]?.parent_id);
		return parent && board.layers?.[parent]
			? offsetOf(parent, seen)
			: NO_OFFSET;
	};

	const commands: IGenericCommand[] = [];
	let changedCanvases = 0;
	for (const canvas of boardCanvases(board)) {
		const measured =
			options.measured?.canvas === canvas ? options.measured : undefined;
		const plan = planCanvasLayout(
			board,
			canvas,
			style,
			{
				reroute: options.reroute,
				edgePathType: options.edgePathType,
				nodeSizes: measured?.nodeSizes,
				pinOffsets: measured?.pinOffsets,
			},
			offsetOf(canvas),
		);
		for (const [id, [x, y]] of plan.chipPositions) {
			const original = board.layers[id]?.coordinates;
			offsets.set(id, [x - (original?.[0] ?? 0), y - (original?.[1] ?? 0)]);
		}
		if (plan.commands.length === 0) continue;
		commands.push(...plan.commands);
		changedCanvases += 1;
	}
	return { commands, changedCanvases };
}
