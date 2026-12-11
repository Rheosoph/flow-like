"use client";

import { useTranslation } from "@flow-like/locales";
import { CheckIcon, PlusIcon, StarIcon } from "lucide-react";
import type { IApp, IMetadata } from "../../../lib";
import { useAppCategoryLabel } from "../../../lib/app-category";
import { cn, sanitizeImageUrl } from "../../../lib/utils";
import { AppTypeMark } from "../../ui/app-type-mark";
import { Badge } from "../../ui/badge";
import { Card } from "../../ui/card";
import { Meter } from "../dashboard/dashboard-primitives";
import type { ListingChecklistItem } from "../dashboard/use-project-signals";
import { formatCurrency } from "../sales/sales-format";

/** Where each readiness item is edited, so a click lands on the field. */
export const CHECKLIST_FIELD: Record<string, string> = {
	name: "listing-name",
	icon: "listing-media",
	banner: "listing-media",
	long: "listing-description",
	category: "listing-category",
	tags: "listing-tags",
	links: "listing-links",
	version: "listing-version",
	changelog: "listing-changelog",
};

export function focusListingField(fieldId: string) {
	const element = document.getElementById(fieldId);
	if (!element) return;
	element.scrollIntoView({ behavior: "smooth", block: "center" });
	const target = element.matches("input, textarea, button")
		? element
		: element.querySelector<HTMLElement>("input, textarea, button");
	target?.focus({ preventScroll: true });
}

function ListingPreviewCard({
	app,
	metadata,
}: Readonly<{ app: IApp; metadata: IMetadata }>) {
	const { t } = useTranslation("settings");
	const categoryLabel = useAppCategoryLabel();
	const banner = metadata.thumbnail
		? sanitizeImageUrl(metadata.thumbnail, "")
		: "";

	return (
		<Card className="gap-0 overflow-hidden p-0">
			{banner ? (
				<img
					src={banner}
					alt=""
					className="h-28 w-full object-cover"
					draggable={false}
				/>
			) : (
				<div className="grid h-28 place-items-center bg-muted text-xs text-muted-foreground">
					{t("listingPage.noBanner", "No banner yet")}
				</div>
			)}
			<div className="space-y-2 px-4 pb-4">
				<AppTypeMark
					type={app.app_type}
					size={52}
					src={sanitizeImageUrl(metadata.icon ?? undefined, "/app-logo.webp")}
					fallback={(metadata.name ?? "").substring(0, 2).toUpperCase()}
					className="-mt-6 rounded-xl ring-2 ring-card"
				/>
				<div className="truncate text-base font-semibold">
					{metadata.name || t("listingPage.untitled", "Untitled app")}
				</div>
				<p className="line-clamp-2 text-sm text-muted-foreground">
					{metadata.description ||
						t("listingPage.noSummary", "No summary yet.")}
				</p>
				<div className="flex flex-wrap gap-1.5">
					{app.primary_category && (
						<Badge variant="outline" className="text-[11px] font-normal">
							{categoryLabel(app.primary_category)}
						</Badge>
					)}
					{app.version && (
						<Badge variant="outline" className="text-[11px] font-normal">
							{`v${app.version}`}
						</Badge>
					)}
					<Badge variant="outline" className="text-[11px] font-normal">
						{app.price && app.price > 0
							? formatCurrency(app.price)
							: t("listingPage.free", "Free")}
					</Badge>
					{app.avg_rating ? (
						<Badge variant="outline" className="gap-1 text-[11px] font-normal">
							{app.avg_rating.toFixed(1)}
							<StarIcon className="size-3 text-amber-500" />
						</Badge>
					) : null}
				</div>
				<div className="pt-1 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
					{t("listingPage.livePreview", "Live preview")}
				</div>
			</div>
		</Card>
	);
}

function ListingReadiness({
	items,
	done,
}: Readonly<{ items: ListingChecklistItem[]; done: number }>) {
	const { t } = useTranslation("settings");
	return (
		<Card className="gap-3 p-4">
			<div className="flex items-baseline justify-between gap-2">
				<span className="text-sm font-semibold">
					{t("listingPage.readyForTheStore", "Ready for the store")}
				</span>
				<span className="text-xs tabular-nums text-muted-foreground">
					{t("listingPage.doneOfTotal", "{{done}} of {{total}}", {
						done,
						total: items.length,
					})}
				</span>
			</div>
			<Meter
				value={done}
				total={items.length}
				tone={done === items.length ? "ok" : "primary"}
			/>
			<ul className="space-y-0.5">
				{items.map((item) => (
					<li key={item.id}>
						<button
							type="button"
							disabled={item.done}
							onClick={() => focusListingField(CHECKLIST_FIELD[item.id])}
							className={cn(
								"flex w-full items-center gap-2 rounded-md px-1.5 py-1 text-left text-xs transition-colors",
								item.done
									? "text-muted-foreground"
									: "text-foreground hover:bg-muted",
							)}
						>
							{item.done ? (
								<CheckIcon className="size-3.5 text-emerald-500" />
							) : (
								<PlusIcon className="size-3.5 text-primary" />
							)}
							{item.label}
						</button>
					</li>
				))}
			</ul>
		</Card>
	);
}

/** The right rail: how the listing looks, and what it still lacks. */
export function ListingAside({
	app,
	metadata,
	items,
	done,
}: Readonly<{
	app: IApp;
	metadata: IMetadata;
	items: ListingChecklistItem[];
	done: number;
}>) {
	return (
		<aside className="flex flex-col gap-4 lg:sticky lg:top-0 lg:self-start">
			<ListingPreviewCard app={app} metadata={metadata} />
			<ListingReadiness items={items} done={done} />
		</aside>
	);
}
