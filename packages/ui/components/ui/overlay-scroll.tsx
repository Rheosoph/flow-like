"use client";

import { Slot } from "@radix-ui/react-slot";
import type * as React from "react";
import { RemoveScroll } from "react-remove-scroll";

/**
 * Lets a portaled, non-modal overlay (popover, non-modal menu) scroll inside a Radix Dialog,
 * Sheet or AlertDialog.
 *
 * Those lock scroll with react-remove-scroll around their overlay, with the content as a shard;
 * the topmost lock cancels every wheel and touchmove outside both. A portaled popover sits in
 * `<body>`, so its list never moves. (Modal menus and popovers lock their content instead, and
 * the lock sees React-portal descendants such as submenus as inside, so those already work.)
 * This stacks a lock on top for the overlay's lifetime; `noIsolation` leaves events outside the
 * overlay alone, so everything else scrolls as before.
 *
 * Wrap the Radix `Content` inside its `Portal`, so the lock unmounts with the overlay. Leave it
 * off a modal overlay: Radix already locks that one, and stacking this on top drops its isolation.
 */
export function OverlayScroll({
	enabled = true,
	children,
}: Readonly<{ enabled?: boolean; children: React.ReactElement }>) {
	return (
		<RemoveScroll
			as={Slot}
			enabled={enabled}
			allowPinchZoom
			noIsolation
			removeScrollBar={false}
		>
			{children}
		</RemoveScroll>
	);
}
