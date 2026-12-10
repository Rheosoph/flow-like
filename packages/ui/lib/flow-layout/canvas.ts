import { type IBoard, type ILayer, ILayerType } from "../schema/flow/board";
import type { INode, IPin } from "../schema/flow/node";
import { IPinType } from "../schema/flow/node";
import type { LayoutComment, LayoutEntity } from "./types";

/** A canvas is the root (`undefined`) or the layer whose inside is being viewed. */
export type CanvasId = string | undefined;
export type PinCache = Map<string, [IPin, INode | ILayer, boolean]>;
export type CanvasOffset = readonly [number, number];

export const NO_OFFSET: CanvasOffset = [0, 0];

export function canvasOf(layer: string | null | undefined): CanvasId {
	return layer ? layer : undefined;
}

/** Modules are virtual files and Function layers are only drawn from inside, so neither is a chip. */
function isChipIn(layer: ILayer, canvas: CanvasId): boolean {
	if (layer.type === ILayerType.Module || layer.type === ILayerType.Function)
		return false;
	return layer.id !== canvas && canvasOf(layer.parent_id) === canvas;
}

function invertPin(pin: IPin): IPin {
	return {
		...pin,
		pin_type:
			pin.pin_type === IPinType.Input ? IPinType.Output : IPinType.Input,
	};
}

/**
 * Every node pin, flagged visible when its node is on `canvas`, then the pins the canvas draws for
 * layers: the open layer's inverted boundary pins and each chip's pins, owned by the node behind them.
 */
export function buildPinCache(board: IBoard, canvas: CanvasId): PinCache {
	const cache: PinCache = new Map();
	for (const node of Object.values(board.nodes)) {
		const visible = canvasOf(node.layer) === canvas;
		for (const pin of Object.values(node.pins)) {
			cache.set(pin.id, [pin, node, visible]);
		}
	}
	for (const layer of Object.values(board.layers ?? {})) {
		if (layer.type === ILayerType.Module) continue;
		if (layer.id === canvas) {
			for (const pin of Object.values(layer.pins ?? {})) {
				const inverted = invertPin(pin);
				cache.set(inverted.id, [inverted, layer, true]);
			}
			continue;
		}
		if (!isChipIn(layer, canvas)) continue;
		for (const pin of Object.values(layer.pins ?? {})) {
			cache.set(pin.id, [pin, cache.get(pin.id)?.[1] ?? layer, true]);
		}
	}
	return cache;
}

function boundaryNode(
	layer: ILayer,
	suffix: "-input" | "-return",
	pins: Record<string, IPin>,
	coordinates: [number, number],
): INode {
	return {
		id: layer.id + suffix,
		category: "",
		coordinates: [...coordinates, 0],
		description: "",
		event_callback: false,
		friendly_name: layer.name,
		fn_refs: null,
		name: layer.id + suffix,
		pins,
		start: suffix === "-input",
	};
}

/**
 * Inside a layer its boundary nodes are real, wired, movable nodes. Leaving them out reflows the
 * body around two anchors the layout never saw. A pinless one would be packed as a stray island and,
 * being a start node, anchor the layer to it, so only wired sides are included. The fallbacks are
 * where `parseBoard` draws a boundary node that has never been saved.
 */
function layerBoundaryNodes(layer: ILayer): INode[] {
	if (layer.type === ILayerType.Module) return [];
	const inputPins: Record<string, IPin> = {};
	const returnPins: Record<string, IPin> = {};
	for (const pin of Object.values(layer.pins ?? {})) {
		const inverted = invertPin(pin);
		if (inverted.pin_type === IPinType.Output)
			inputPins[inverted.id] = inverted;
		else returnPins[inverted.id] = inverted;
	}
	const nodes: INode[] = [];
	if (Object.keys(inputPins).length > 0)
		nodes.push(
			boundaryNode(layer, "-input", inputPins, [
				layer.in_coordinates?.[0] ?? -200,
				layer.in_coordinates?.[1] ?? 0,
			]),
		);
	if (Object.keys(returnPins).length > 0)
		nodes.push(
			boundaryNode(layer, "-return", returnPins, [
				layer.out_coordinates?.[0] ?? 200,
				layer.out_coordinates?.[1] ?? 0,
			]),
		);
	return nodes;
}

export interface CanvasContent {
	layerNodes: INode[];
	layerEntities: LayoutEntity[];
	comments: LayoutComment[];
}

/**
 * Everything one canvas draws. `offset` moves what a moved layer chip carries along on the backend
 * (its nodes, comments and child chips, never its boundary nodes), so a canvas planned after its
 * chip moved sees the coordinates the backend will hold by then.
 */
export function collectCanvas(
	board: IBoard,
	canvas: CanvasId,
	offset: CanvasOffset = NO_OFFSET,
): CanvasContent {
	const [dx, dy] = offset;
	const shifted = (coordinates: number[] | null | undefined): number[] => [
		(coordinates?.[0] ?? 0) + dx,
		(coordinates?.[1] ?? 0) + dy,
		coordinates?.[2] ?? 0,
	];
	const moved = dx !== 0 || dy !== 0;

	const layerNodes: INode[] = [];
	for (const node of Object.values(board.nodes)) {
		if (canvasOf(node.layer) !== canvas) continue;
		layerNodes.push(
			moved ? { ...node, coordinates: shifted(node.coordinates) } : node,
		);
	}
	const openLayer = canvas ? board.layers?.[canvas] : undefined;
	if (openLayer) layerNodes.push(...layerBoundaryNodes(openLayer));

	const layerEntities: LayoutEntity[] = [];
	for (const layer of Object.values(board.layers ?? {})) {
		if (isChipIn(layer, canvas))
			layerEntities.push({
				id: layer.id,
				coordinates: shifted(layer.coordinates),
			});
	}

	const comments: LayoutComment[] = [];
	for (const comment of Object.values(board.comments ?? {})) {
		if (canvasOf(comment.layer) !== canvas) continue;
		comments.push({
			id: comment.id,
			x: (comment.coordinates[0] ?? 0) + dx,
			y: (comment.coordinates[1] ?? 0) + dy,
			width: comment.width ?? 200,
			height: comment.height ?? 200,
			isLocked: comment.is_locked === true,
		});
	}

	return { layerNodes, layerEntities, comments };
}

/** The root first, then every layer after its parent, so a chip moves before its inside is laid out. */
export function boardCanvases(board: IBoard): CanvasId[] {
	const layers = board.layers ?? {};
	const depths = new Map<string, number>();
	const depthOf = (id: string, seen: Set<string>): number => {
		const known = depths.get(id);
		if (known !== undefined) return known;
		const parent = canvasOf(layers[id]?.parent_id);
		const depth =
			parent && layers[parent] && !seen.has(parent)
				? depthOf(parent, seen.add(id)) + 1
				: 1;
		depths.set(id, depth);
		return depth;
	};
	const ids = Object.keys(layers);
	for (const id of ids) depthOf(id, new Set());
	ids.sort(
		(a, b) => (depths.get(a) ?? 0) - (depths.get(b) ?? 0) || a.localeCompare(b),
	);
	return [undefined, ...ids];
}
