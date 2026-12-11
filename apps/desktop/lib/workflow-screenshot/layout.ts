import {
	type LayoutStyle,
	computeFlowLayoutDetailed,
} from "@flow-like/flow-like-ui/lib/flow-auto-layout";
import {
	boardCanvases,
	collectCanvas,
} from "@flow-like/flow-like-ui/lib/flow-layout/canvas";
import type { IBoard } from "@flow-like/flow-like-ui/lib/schema/flow/board";

/**
 * Apply the same pure layout engine used by FlowBoard to every canvas in a board. The interactive
 * app normally supplies measured DOM sizes; headless preparation deliberately uses the engine's
 * renderer-mirrored fallback measurements so the board is formatted before Chromium opens it.
 */
export function autoLayoutWorkflowBoard(
	board: IBoard,
	style: LayoutStyle,
): { canvases: number; positioned: number } {
	let laidOutCanvases = 0;
	let positioned = 0;

	for (const currentLayer of boardCanvases(board)) {
		const { layerNodes, layerEntities, comments } = collectCanvas(
			board,
			currentLayer,
		);
		if (layerNodes.length === 0 && layerEntities.length === 0) continue;
		const openLayer = currentLayer ? board.layers[currentLayer] : undefined;
		const { positions, commentPositions } = computeFlowLayoutDetailed(
			{
				layerNodes,
				layerEntities,
				boardLayers: board.layers,
				currentLayer,
				preserveAutoReroutes: true,
				comments,
			},
			style,
		);

		for (const [id, [x, y]] of positions) {
			if (currentLayer && id === `${currentLayer}-input` && openLayer) {
				openLayer.in_coordinates = [x, y, 0];
				positioned += 1;
				continue;
			}
			if (currentLayer && id === `${currentLayer}-return` && openLayer) {
				openLayer.out_coordinates = [x, y, 0];
				positioned += 1;
				continue;
			}
			const node = board.nodes[id];
			if (node) {
				node.coordinates = [x, y, 0];
				positioned += 1;
				continue;
			}
			const layer = board.layers[id];
			if (layer) {
				layer.coordinates = [x, y, 0];
				positioned += 1;
			}
		}
		for (const [id, [x, y]] of commentPositions) {
			const comment = board.comments[id];
			if (!comment) continue;
			comment.coordinates = [x, y, 0];
		}
		laidOutCanvases += 1;
	}

	return { canvases: laidOutCanvases, positioned };
}
