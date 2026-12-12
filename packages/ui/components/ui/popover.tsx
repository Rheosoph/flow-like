"use client";

import * as PopoverPrimitive from "@radix-ui/react-popover";
import * as React from "react";

import { cn } from "../../lib/utils";
import { OverlayScroll } from "./overlay-scroll";
import { usePortalContainer } from "./portal-container";

const PopoverModalContext = React.createContext(false);

function Popover({
	...props
}: Readonly<React.ComponentProps<typeof PopoverPrimitive.Root>>) {
	return (
		<PopoverModalContext.Provider value={props.modal ?? false}>
			<PopoverPrimitive.Root data-slot="popover" {...props} />
		</PopoverModalContext.Provider>
	);
}

function PopoverTrigger({
	...props
}: React.ComponentProps<typeof PopoverPrimitive.Trigger>) {
	return <PopoverPrimitive.Trigger data-slot="popover-trigger" {...props} />;
}

function PopoverContent({
	className,
	align = "center",
	sideOffset = 4,
	...props
}: React.ComponentProps<typeof PopoverPrimitive.Content>) {
	const portalContainer = usePortalContainer();
	const modal = React.useContext(PopoverModalContext);
	return (
		<PopoverPrimitive.Portal container={portalContainer}>
			<OverlayScroll enabled={!modal}>
				<PopoverPrimitive.Content
					data-slot="popover-content"
					align={align}
					sideOffset={sideOffset}
					className={cn(
						"bg-popover/95 backdrop-blur-md text-popover-foreground data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 data-[side=bottom]:slide-in-from-top-2 data-[side=left]:slide-in-from-right-2 data-[side=right]:slide-in-from-left-2 data-[side=top]:slide-in-from-bottom-2 z-50 w-72 origin-(--radix-popover-content-transform-origin) rounded-lg border border-border/50 p-4 shadow-xl outline-hidden",
						className,
					)}
					{...props}
				/>
			</OverlayScroll>
		</PopoverPrimitive.Portal>
	);
}

function PopoverAnchor({
	...props
}: React.ComponentProps<typeof PopoverPrimitive.Anchor>) {
	return <PopoverPrimitive.Anchor data-slot="popover-anchor" {...props} />;
}

export { Popover, PopoverTrigger, PopoverContent, PopoverAnchor };
