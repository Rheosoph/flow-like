"use client";

import type { ComponentProps, ReactNode } from "react";
import { cn } from "../../../lib/utils";
import {
	Sheet,
	SheetContent,
	SheetDescription,
	SheetHeader,
	SheetTitle,
} from "../../ui/sheet";

/** A full-width row of a phone sheet: icon, label and an optional hint, at least 48px tall. */
export const PHONE_ROW =
	"flex min-h-12 w-full items-center gap-3.5 rounded-xl px-3 text-left text-[15px] text-foreground outline-none transition-colors hover:bg-muted/60 focus-visible:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 [&_svg]:size-4.5 [&_svg]:shrink-0";

/** The header's title as a button that opens a sheet: a face or icon, a name and a chevron. */
export const PHONE_TITLE_TRIGGER =
	"flex h-11 min-w-0 max-w-full items-center gap-2 rounded-full px-2.5 text-foreground outline-none transition-colors hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring";

/** The small grey heading over a group of sheet rows. */
export function PhoneSheetLabel({
	children,
	className,
}: Readonly<{ children: ReactNode; className?: string }>) {
	return (
		<p
			className={cn(
				"m-0 px-2 pt-1 pb-1 text-[13px] text-muted-foreground",
				className,
			)}
		>
			{children}
		</p>
	);
}

export function PhoneSheetSeparator() {
	return <div aria-hidden className="mx-2 my-1.5 h-px shrink-0 bg-border" />;
}

export interface PhoneSheetProps
	extends Pick<ComponentProps<typeof Sheet>, "open" | "onOpenChange"> {
	/** Read by assistive technology; shown only with `showTitle`. */
	title: string;
	description?: string;
	showTitle?: boolean;
	className?: string;
	/** Runs as the closed sheet hands focus back; prevent it to keep focus where an action put it. */
	onCloseAutoFocus?: (event: Event) => void;
	children: ReactNode;
}

/** A bottom sheet with a grab handle, as the phone's pickers and menus use. */
export function PhoneSheet({
	open,
	onOpenChange,
	title,
	description,
	showTitle = false,
	className,
	onCloseAutoFocus,
	children,
}: Readonly<PhoneSheetProps>) {
	return (
		<Sheet open={open} onOpenChange={onOpenChange}>
			<SheetContent
				side="bottom"
				onCloseAutoFocus={onCloseAutoFocus}
				className="max-h-[88dvh] gap-0 overflow-hidden rounded-t-[22px] border-border bg-card text-card-foreground [&>button]:hidden [&>div:nth-child(2)]:min-h-0 [&>div:nth-child(2)]:flex-1"
			>
				<div className="flex min-h-0 flex-1 flex-col">
					<span
						aria-hidden
						className="mx-auto mt-2 mb-1.5 h-1.25 w-9.5 shrink-0 rounded-full bg-muted-foreground/40"
					/>
					<SheetHeader className={cn("p-0", !showTitle && "sr-only")}>
						<SheetTitle className="px-5 pt-1 pb-2 text-base">
							{title}
						</SheetTitle>
						{description && <SheetDescription>{description}</SheetDescription>}
					</SheetHeader>
					<div
						className={cn(
							"flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto overscroll-contain px-3 pb-6",
							className,
						)}
					>
						{children}
					</div>
				</div>
			</SheetContent>
		</Sheet>
	);
}
