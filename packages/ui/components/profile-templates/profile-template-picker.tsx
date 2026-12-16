"use client";

import { useTranslation } from "@flow-like/locales";
import { Bot, Boxes, Check, Layers3 } from "lucide-react";
import { describeProfileTheme } from "../../lib/profile-themes";
import type { IProfile } from "../../lib/schema/profile/profile";
import { cn } from "../../lib/utils";
import { Avatar, AvatarFallback, AvatarImage } from "../ui/avatar";
import { Skeleton } from "../ui/skeleton";

export type ProfileTemplatePickerProps = {
	templates: readonly IProfile[];
	loading?: boolean;
	disabled?: boolean;
	emptyMessage?: string;
	className?: string;
} & (
	| {
			mode?: "single";
			selectedId: string | null;
			onSelect: (id: string | null) => void;
	  }
	| {
			mode: "multiple";
			selectedIds: readonly string[];
			onSelectIds: (ids: string[]) => void;
	  }
);

function TemplateContents({ template }: { template: IProfile }) {
	const { t } = useTranslation("common");
	const bits = template.bits?.length ?? 0;
	const apps = template.apps?.length ?? 0;
	const bots = template.template_bots?.length ?? 0;

	return (
		<span className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
			{bits > 0 && (
				<span className="flex items-center gap-1">
					<Boxes className="size-3.5" />
					{t("profileTemplates.bitCount", "{{count}} bits", {
						count: bits,
						defaultValue_one: "{{count}} bit",
					})}
				</span>
			)}
			{apps > 0 && (
				<span className="flex items-center gap-1">
					<Layers3 className="size-3.5" />
					{t("profileTemplates.appCount", "{{count}} apps", {
						count: apps,
						defaultValue_one: "{{count}} app",
					})}
				</span>
			)}
			{bots > 0 && (
				<span className="flex items-center gap-1">
					<Bot className="size-3.5" />
					{t("profileTemplates.botCount", "{{count}} bots", {
						count: bots,
						defaultValue_one: "{{count}} bot",
					})}
				</span>
			)}
			{!bits && !apps && !bots && describeProfileTheme(template.theme).label}
		</span>
	);
}

export function ProfileTemplatePicker(
	props: Readonly<ProfileTemplatePickerProps>,
) {
	const { t } = useTranslation("common");
	const { templates, loading, disabled, emptyMessage, className } = props;
	const multiple = props.mode === "multiple";
	const layout = cn(
		"grid min-w-0 content-start",
		multiple ? "gap-3 sm:grid-cols-2 lg:grid-cols-3" : "auto-rows-max gap-2",
		className,
	);

	if (loading) {
		return (
			<div className={layout} aria-busy="true">
				{[0, 1, 2].map((key) => (
					<Skeleton
						key={key}
						className={cn("rounded-xl", multiple ? "h-56" : "h-[4.5rem]")}
					/>
				))}
			</div>
		);
	}

	if (templates.length === 0) {
		return (
			<div
				className={cn(
					"rounded-xl border border-dashed px-6 py-8 text-center text-sm text-muted-foreground",
					className,
				)}
			>
				{emptyMessage ??
					t(
						"profileTemplates.noTemplates",
						"No starter profile templates are available on this hub yet.",
					)}
			</div>
		);
	}

	const toggle = (id: string) => {
		if (props.mode === "multiple") {
			props.onSelectIds(
				props.selectedIds.includes(id)
					? props.selectedIds.filter((item) => item !== id)
					: [...props.selectedIds, id],
			);
		} else {
			props.onSelect(id);
		}
	};

	return (
		<div className={layout}>
			{templates.map((template) => {
				const id = template.id ?? template.name;
				const selected = multiple
					? props.selectedIds.includes(id)
					: props.selectedId === id;
				const banner = multiple && template.thumbnail;
				return (
					<button
						key={id}
						type="button"
						aria-pressed={selected}
						disabled={disabled}
						onClick={() => toggle(id)}
						className={cn(
							"flex min-w-0 cursor-pointer flex-col overflow-hidden rounded-xl border text-left transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring disabled:cursor-wait",
							selected
								? "border-primary bg-primary/5"
								: "border-transparent hover:bg-muted/60",
							multiple &&
								!selected &&
								"border-border bg-card hover:border-primary/40",
						)}
					>
						{banner && (
							<img
								src={banner}
								alt=""
								className="aspect-[2.6] w-full object-cover"
							/>
						)}
						<span
							className={cn(
								"flex w-full items-center gap-3",
								multiple ? "px-4 pt-4" : "p-2.5 md:p-3",
							)}
						>
							{!banner && (
								<Avatar className="size-11 rounded-lg">
									<AvatarImage
										className="object-cover"
										src={template.icon || template.thumbnail || undefined}
										alt=""
									/>
									<AvatarFallback className="rounded-lg text-sm font-semibold">
										{template.name.trim().slice(0, 2).toUpperCase() || "WP"}
									</AvatarFallback>
								</Avatar>
							)}
							<span className="min-w-0 flex-1 space-y-1">
								<span className="block text-sm font-semibold leading-snug [overflow-wrap:anywhere]">
									{template.name}
								</span>
								{!multiple && <TemplateContents template={template} />}
							</span>
							<span
								aria-hidden
								className={cn(
									"grid size-5 shrink-0 place-items-center border",
									multiple ? "rounded-md" : "rounded-full",
									selected
										? "border-primary bg-primary text-primary-foreground"
										: "border-muted-foreground/30 bg-card",
								)}
							>
								{selected && <Check className="size-3.5" strokeWidth={3} />}
							</span>
						</span>
						{multiple && (
							<span className="flex w-full grow flex-col justify-between gap-3 px-4 pt-2 pb-4">
								<span className="line-clamp-3 text-sm leading-5 text-muted-foreground [overflow-wrap:anywhere]">
									{template.description}
								</span>
								<TemplateContents template={template} />
							</span>
						)}
					</button>
				);
			})}
		</div>
	);
}
