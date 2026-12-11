import {
	type IBoard,
	type IComment,
	ICommentType,
	type ILayer,
	ILayerType,
} from "../schema/flow/board";
import {
	type IPin,
	IPinType,
	IValueType,
	IVariableType,
} from "../schema/flow/node";
import { GraphBuilder } from "./test-fixtures";

export function execPin(
	id: string,
	pinType: IPinType,
	connectedTo: string[],
): IPin {
	return {
		connected_to: connectedTo,
		data_type: IVariableType.Execution,
		depends_on: [],
		description: id,
		friendly_name: id,
		id,
		index: 1,
		name: id,
		pin_type: pinType,
		value_type: IValueType.Normal,
	};
}

export function layer(
	id: string,
	type: ILayerType,
	options: { parent?: string; coordinates?: number[]; pins?: IPin[] } = {},
): ILayer {
	return {
		comments: {},
		coordinates: options.coordinates ?? [0, 0, 0],
		id,
		name: id,
		nodes: {},
		parent_id: options.parent,
		pins: Object.fromEntries((options.pins ?? []).map((pin) => [pin.id, pin])),
		type,
		variables: {},
	};
}

function comment(id: string, layerId: string, coordinates: number[]): IComment {
	return {
		comment_type: ICommentType.Text,
		content: id,
		coordinates,
		id,
		layer: layerId,
		timestamp: { nanos_since_epoch: 0, secs_since_epoch: 0 },
	};
}

/** Root → chip L (→ chip M inside), plus a function F and a module X, all scattered. */
export function scatteredBoard(): IBoard {
	const graph = new GraphBuilder();
	graph.exec("start", { execIn: false, start: true, coordinates: [40, 700] });
	graph.exec("a", { coordinates: [900, -300], dataIns: 1 });
	graph.exec("b", { coordinates: [-500, 60] });
	graph.pure("value", { coordinates: [-800, -800] });
	graph.execLink("start", "a");
	graph.execLink("a", "b");
	graph.dataLink("value", "a");

	graph.exec("l1", { layer: "L", coordinates: [800, 800] });
	graph.exec("l2", { layer: "L", coordinates: [-300, 20] });
	graph.exec("l3", { layer: "L", coordinates: [55, -640] });
	graph.execLink("l1", "l2");
	graph.execLink("l2", "l3");

	graph.exec("m1", { layer: "M", coordinates: [700, 10] });
	graph.exec("m2", { layer: "M", coordinates: [-700, 420] });
	graph.execLink("m1", "m2");

	graph.exec("f1", { layer: "F", coordinates: [300, 300] });
	graph.exec("f2", { layer: "F", coordinates: [-300, -300] });
	graph.execLink("f1", "f2");

	graph.exec("x1", { layer: "X", coordinates: [10, 900] });
	graph.exec("x2", { layer: "X", coordinates: [10, -900] });
	graph.execLink("x1", "x2");

	const layers = [
		layer("L", ILayerType.Collapsed, {
			coordinates: [2400, 1800, 0],
			pins: [execPin("L:in", IPinType.Input, ["l1:exec-in"])],
		}),
		layer("M", ILayerType.Collapsed, {
			parent: "L",
			coordinates: [-900, 1200, 0],
		}),
		layer("F", ILayerType.Function),
		layer("X", ILayerType.Module, {
			pins: [execPin("X:in", IPinType.Input, ["x1:exec-in"])],
		}),
	];
	return {
		nodes: Object.fromEntries(graph.nodes),
		layers: Object.fromEntries(layers.map((l) => [l.id, l])),
		comments: { note: comment("note", "L", [810, 790, 0]) },
	} as unknown as IBoard;
}
