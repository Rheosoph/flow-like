"use client";

import { useTranslation } from "@flow-like/locales";
import { AppWindowIcon, ChevronUpIcon, XIcon } from "lucide-react";
import { cn } from "../../lib/utils";
import type { InlineAppPage } from "../../state/global-chat/global-chat-store";
import { useAppPagePreview } from "../../state/global-chat/inline-app-page-stage";
import { useAppIdentity } from "../interfaces/phone-app-title";
import { AppTypeMark } from "../ui/app-type-mark";

/** The icon of the app a page belongs to, or a window glyph until the app list loads. */
export function AppPageMark({
	appId,
	size,
}: Readonly<{ appId: string; size: number }>) {
	const app = useAppIdentity(appId);
	if (!app)
		return (
			<span
				className="flex shrink-0 items-center justify-center rounded-xl bg-muted text-muted-foreground"
				style={{ width: size, height: size }}
				aria-hidden
			>
				<AppWindowIcon className="size-1/2" />
			</span>
		);
	return (
		<AppTypeMark
			type={app.type}
			size={size}
			src={app.icon}
			fallback={app.initials}
			hideBadge
		/>
	);
}

interface InlineAppPagePreviewCardProps {
	page: InlineAppPage;
	staged: boolean;
	onOpen: (page: InlineAppPage) => void;
	onClose: (page: InlineAppPage) => void;
}

/**
 * A bot-opened page in its reply on a phone: a still of the page and what it is. The page itself
 * opens full screen; a closed page keeps this card so it can be opened again.
 */
export function InlineAppPagePreviewCard({
	page,
	staged,
	onOpen,
	onClose,
}: Readonly<InlineAppPagePreviewCardProps>) {
	const { t } = useTranslation("chat");
	const app = useAppIdentity(page.appId);
	const preview = useAppPagePreview(page.appId, page.eventId);
	const closed = Boolean(page.closed);
	let status = app?.name ?? "";
	if (closed) status = t("pageStage.closed", "Closed");
	else if (staged) status = t("pageStage.onScreen", "On screen");

	return (
		<div className="relative mb-2 w-full max-w-80" data-slot="app-page-card">
			<button
				type="button"
				onClick={() => onOpen(page)}
				className="block w-full overflow-hidden rounded-2xl border border-border bg-card text-left shadow-sm outline-none transition-colors hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring"
			>
				{!closed && (
					<span className="relative flex aspect-4/3 w-full items-center justify-center overflow-hidden border-b border-border/70 bg-muted/40">
						{preview ? (
							<img
								src={preview}
								alt=""
								className="size-full object-cover object-top"
								draggable={false}
							/>
						) : (
							<AppPageMark appId={page.appId} size={56} />
						)}
					</span>
				)}
				<span className="flex items-center gap-3 p-3">
					{closed && <AppPageMark appId={page.appId} size={36} />}
					<span className="min-w-0 flex-1">
						<span className="block truncate text-[15px] font-semibold">
							{page.name}
						</span>
						{status && (
							<span className="block truncate text-[13px] text-muted-foreground">
								{status}
							</span>
						)}
					</span>
					<span
						className={cn(
							"flex h-10 shrink-0 items-center rounded-full px-4 text-[15px] font-semibold",
							closed
								? "border border-border text-foreground"
								: "bg-foreground text-background",
						)}
					>
						{closed
							? t("pageStage.openAgain", "Open again")
							: t("pageStage.open", "Open")}
					</span>
				</span>
			</button>
			{!closed && (
				<button
					type="button"
					onClick={() => onClose(page)}
					aria-label={t("pageStage.close", "Close {{name}}", {
						name: page.name,
					})}
					className="absolute top-2 right-2 flex size-11 items-center justify-center rounded-full bg-background/90 text-foreground shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
				>
					<XIcon className="size-4.5" aria-hidden />
				</button>
			)}
		</div>
	);
}

/** Above the composer while a page is open but the chat shows: back to the page, or close it. */
export function ParkedAppPagePill({
	page,
	onOpen,
	onClose,
}: Readonly<{
	page: InlineAppPage;
	onOpen: (page: InlineAppPage) => void;
	onClose: (page: InlineAppPage) => void;
}>) {
	const { t } = useTranslation("chat");
	return (
		<div
			className="flex h-14 items-center gap-1 rounded-full border border-border bg-card pr-1.5 shadow-sm"
			data-slot="parked-app-page"
		>
			<button
				type="button"
				onClick={() => onOpen(page)}
				className="flex h-full min-w-0 flex-1 items-center gap-3 rounded-full pl-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring"
			>
				<AppPageMark appId={page.appId} size={36} />
				<span className="min-w-0 flex-1">
					<span className="block truncate text-[15px] font-semibold">
						{page.name}
					</span>
					<span className="block truncate text-[13px] text-muted-foreground">
						{t("pageStage.backToPage", "Back to page")}
					</span>
				</span>
				<ChevronUpIcon
					className="size-5 shrink-0 text-muted-foreground"
					aria-hidden
				/>
			</button>
			<button
				type="button"
				onClick={() => onClose(page)}
				aria-label={t("pageStage.close", "Close {{name}}", {
					name: page.name,
				})}
				className="flex size-11 shrink-0 items-center justify-center rounded-full text-muted-foreground outline-none hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
			>
				<XIcon className="size-4.5" aria-hidden />
			</button>
		</div>
	);
}
