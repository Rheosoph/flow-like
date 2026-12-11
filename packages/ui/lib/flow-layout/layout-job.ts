import type { IBoard, IComment, ILayer } from "../schema/flow/board";
import type { IGenericCommand } from "../schema/flow/board/commands/generic-command";
import type { INode, IPin } from "../schema/flow/node";
import {
	type BoardLayoutOptions,
	type CanvasLayoutOptions,
	planBoardLayout,
	planCanvasLayout,
} from "./board";
import type { CanvasId } from "./canvas";
import { isRerouteNode } from "./measure";
import type { LayoutStyle } from "./types";

export type LayoutJob =
	| {
			scope: "layer";
			board: IBoard;
			style: LayoutStyle;
			canvas: CanvasId;
			options: CanvasLayoutOptions;
	  }
	| {
			scope: "board";
			board: IBoard;
			style: LayoutStyle;
			options: BoardLayoutOptions;
	  };

export function runLayoutJob(job: LayoutJob): IGenericCommand[] {
	return job.scope === "board"
		? planBoardLayout(job.board, job.style, job.options).commands
		: planCanvasLayout(job.board, job.canvas, job.style, job.options).commands;
}

function slimPin(pin: IPin): IPin {
	return {
		id: pin.id,
		name: pin.name,
		friendly_name: "",
		description: "",
		pin_type: pin.pin_type,
		data_type: pin.data_type,
		value_type: pin.value_type,
		index: pin.index,
		connected_to: pin.connected_to,
		depends_on: pin.depends_on,
		schema: pin.schema,
		options: pin.options,
	};
}

function slimPins(
	pins: Record<string, IPin> | undefined,
): Record<string, IPin> {
	const slim: Record<string, IPin> = {};
	for (const [id, pin] of Object.entries(pins ?? {})) slim[id] = slimPin(pin);
	return slim;
}

/** Reroutes stay whole: a routed layout may remove them, and that command carries the node for undo. */
function slimNode(node: INode): INode {
	if (isRerouteNode(node)) return node;
	return {
		id: node.id,
		name: node.name,
		friendly_name: "",
		description: "",
		category: "",
		layer: node.layer,
		coordinates: node.coordinates,
		start: node.start,
		event_callback: false,
		fn_refs: node.fn_refs,
		auto_reroute: node.auto_reroute,
		wasm: node.wasm,
		pins: slimPins(node.pins),
	};
}

function slimLayer(layer: ILayer): ILayer {
	return {
		id: layer.id,
		name: layer.name,
		type: layer.type,
		parent_id: layer.parent_id,
		coordinates: layer.coordinates,
		in_coordinates: layer.in_coordinates,
		out_coordinates: layer.out_coordinates,
		pins: slimPins(layer.pins),
		nodes: Object.fromEntries(
			Object.entries(layer.nodes ?? {}).map(([id, node]) => [
				id,
				slimNode(node),
			]),
		),
		comments: {},
		variables: {},
	};
}

function slimComment(comment: IComment): IComment {
	return {
		id: comment.id,
		layer: comment.layer,
		coordinates: comment.coordinates,
		width: comment.width,
		height: comment.height,
		is_locked: comment.is_locked,
		comment_type: comment.comment_type,
		content: "",
		timestamp: comment.timestamp,
	};
}

/**
 * The part of a board the layout reads. Pin default values, descriptions, variables and refs are
 * most of a large board and copying them into the worker would block the thread this avoids.
 */
export function slimBoardForLayout(board: IBoard): IBoard {
	const map = <T, R>(
		record: Record<string, T> | undefined,
		slim: (t: T) => R,
	) => {
		const out: Record<string, R> = {};
		for (const [id, value] of Object.entries(record ?? {}))
			out[id] = slim(value);
		return out;
	};
	return {
		id: board.id,
		nodes: map(board.nodes, slimNode),
		layers: map(board.layers, slimLayer),
		comments: map(board.comments, slimComment),
	} as IBoard;
}

function sameEntries<T>(
	a: Record<string, T> | undefined,
	b: Record<string, T> | undefined,
): boolean {
	if (a === b) return true;
	const keys = Object.keys(a ?? {});
	if (keys.length !== Object.keys(b ?? {}).length) return false;
	return keys.every((key) => a?.[key] === b?.[key]);
}

/**
 * Board sync keeps every unchanged node, layer and comment object across snapshots, so a plan made
 * from `planned` still fits `current` exactly when no entry was replaced, added or removed.
 */
export function sameLayoutInput(
	planned: IBoard,
	current: IBoard | undefined,
): boolean {
	if (!current) return false;
	if (planned === current) return true;
	return (
		sameEntries(planned.nodes, current.nodes) &&
		sameEntries(planned.layers, current.layers) &&
		sameEntries(planned.comments, current.comments)
	);
}
