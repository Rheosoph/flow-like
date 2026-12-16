"use client";
import { createSlatePlugin } from "platejs";

import { RenderBoundary } from "../../ui/render-boundary";

export const BLOCK_BOUNDARY_KEY = "block_boundary";

/**
 * Generated Markdown reaches renderers (charts, maps, math, embeds) that throw
 * on malformed input. Each top-level block gets its own boundary, so one bad
 * block shows a notice instead of taking the message or page down with it.
 */
export const BaseBlockBoundaryPlugin = createSlatePlugin({
	key: BLOCK_BOUNDARY_KEY,
	render: {
		aboveNodes: ({ path }) =>
			path?.length === 1
				? ({ element, children }) => (
						<RenderBoundary
							culprit="markdown/block"
							resetKey={element}
							className="my-2"
						>
							{children}
						</RenderBoundary>
					)
				: undefined,
	},
});

export const BaseBlockBoundaryKit = [BaseBlockBoundaryPlugin];
