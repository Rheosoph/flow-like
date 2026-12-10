"use client";

import { useTranslation } from "@flow-like/locales";
import { Bot, Boxes, Check, Layers3 } from "lucide-react";
import { describeProfileTheme } from "../../lib/profile-themes";
import type { IProfile } from "../../lib/schema/profile/profile";
import { cn } from "../../lib/utils";
import { Avatar, AvatarFallback, AvatarImage } from "../ui/avatar";
import { Badge } from "../ui/badge";
import { Skeleton } from "../ui/skeleton";

export type ProfileTemplatePickerProps =
	| {
			mode?: "single";
			templates: readonly IProfile[];
			selectedId: string | null;
			onSelect: (id: string | null) => void;
			loading?: boolean;
			emptyMessage?: string;
			className?: string;
	  }
	| {
			mode: "multiple";
			templates: readonly IProfile[];
			selectedIds: readonly string[];
			onSelectIds: (ids: string[]) => void;
			loading?: boolean;
			emptyMessage?: string;
			className?: string;
	  };

/**
 * Displays hub starter profile templates as selectable workspace cards.
 */
export function ProfileTemplatePicker(
	props: Readonly<ProfileTemplatePickerProps>,
) {
	const { t } = useTranslation("common");
	const {
		templates,
		loading = false,
		emptyMessage = t(
			"profileTemplates.noTemplates",
			"No starter profile templates are available on this hub yet.",
		),
		className,
	} = props;

	if (loading) {
		return (
			<div className={cn("grid gap-3 sm:grid-cols-2", className)}>
				{[0, 1, 2].map((key) => (
					<div key={key} className="space-y-3 rounded-2xl border bg-card p-4">
						<div className="flex items-center gap-3">
							<Skeleton className="h-11 w-11 rounded-xl" />
							<div className="flex-1 space-y-2">
								<Skeleton className="h-4 w-32" />
								<Skeleton className="h-3 w-48" />
							</div>
						</div>
						<Skeleton className="h-3 w-full" />
						<Skeleton className="h-5 w-40" />
					</div>
				))}
			</div>
		);
	}

	if (templates.length === 0) {
		return (
			<div
				className={cn(
					"rounded-2xl border border-dashed px-6 py-8 text-center text-sm text-muted-foreground",
					className,
				)}
			>
				{emptyMessage}
			</div>
		);
	}

	const isSelected = (id: string) =>
		props.mode === "multiple"
			? props.selectedIds.includes(id)
			: props.selectedId === id;

	const toggle = (id: string) => {
		if (props.mode === "multiple") {
			const next = props.selectedIds.includes(id)
				? props.selectedIds.filter((item) => item !== id)
				: [...props.selectedIds, id];
			props.onSelectIds(next);
		} else {
			props.onSelect(id);
		}
	};

	return (
		<div className={cn("grid gap-3 sm:grid-cols-2", className)}>
			{templates.map((template) => {
				const templateId = template.id ?? template.name;
				const selected = isSelected(templateId);
				const themeInfo = describeProfileTheme(template.theme);
				const bitsCount = template.bits?.length ?? 0;
				const appsCount = template.apps?.length ?? 0;
				const botsCount = template.template_bots?.length ?? 0;
				const initials = template.name.trim().slice(0, 2).toUpperCase() || "WP";

				return (
					<button
						key={templateId}
						type="button"
						aria-pressed={selected}
						onClick={() => toggle(templateId)}
						className={cn(
							"group relative flex flex-col justify-between overflow-hidden rounded-2xl border bg-card text-left transition-all",
							selected
								? "border-primary ring-2 ring-primary/25"
								: "border-border hover:border-primary/40 hover:bg-muted/20",
						)}
					>
						{template.thumbnail ? (
							<div className="h-20 w-full overflow-hidden border-b bg-muted">
								<img
									src={template.thumbnail}
									alt=""
									className="h-full w-full object-cover"
								/>
							</div>
						) : null}
						<div className="flex flex-1 flex-col justify-between gap-3 p-4">
							<div className="space-y-2.5">
								<div className="flex items-start justify-between gap-3">
									<div className="flex min-w-0 items-center gap-3">
										<Avatar className="h-10 w-10 shrink-0 rounded-xl border">
											<AvatarImage
												className="object-cover"
												src={template.icon ?? undefined}
												alt={template.name}
											/>
											<AvatarFallback className="rounded-xl text-xs font-semibold">
												{initials}
											</AvatarFallback>
										</Avatar>
										<div className="min-w-0">
											<div className="truncate text-sm font-semibold">
												{template.name}
											</div>
											<div className="flex items-center gap-1.5 text-xs text-muted-foreground">
												{themeInfo.primary ? (
													<span
														aria-hidden
														className="inline-block size-2.5 rounded-full border border-border"
														style={{ backgroundColor: themeInfo.primary }}
													/>
												) : null}
												<span className="truncate">{themeInfo.label}</span>
											</div>
										</div>
									</div>
									<span
										className={cn(
											"grid size-5 shrink-0 place-items-center rounded-full border transition-colors",
											selected
												? "border-primary bg-primary text-primary-foreground"
												: "border-muted-foreground/30 bg-background",
										)}
									>
										{selected ? <Check className="h-3 w-3" /> : null}
									</span>
								</div>

								{template.description ? (
									<p className="line-clamp-2 text-xs leading-relaxed text-muted-foreground">
										{template.description}
									</p>
								) : null}

								{template.tags && template.tags.length > 0 ? (
									<div className="flex flex-wrap gap-1">
										{template.tags.slice(0, 3).map((tag) => (
											<Badge
												key={tag}
												variant="secondary"
												className="px-1.5 py-0 text-[10px]"
											>
												{tag}
											</Badge>
										))}
									</div>
								) : null}
							</div>

							<div className="flex flex-wrap items-center gap-3 border-t pt-2.5 text-xs text-muted-foreground">
								<span className="flex items-center gap-1">
									<Boxes className="h-3.5 w-3.5" />
									{t("profileTemplates.bitCount", "{{count}} bits", {
										count: bitsCount,
										defaultValue_one: "{{count}} bit",
									})}
								</span>
								<span className="flex items-center gap-1">
									<Layers3 className="h-3.5 w-3.5" />
									{t("profileTemplates.appCount", "{{count}} apps", {
										count: appsCount,
										defaultValue_one: "{{count}} app",
									})}
								</span>
								{botsCount > 0 ? (
									<span className="flex items-center gap-1">
										<Bot className="h-3.5 w-3.5" />
										{t("profileTemplates.botCount", "{{count}} bots", {
											count: botsCount,
											defaultValue_one: "{{count}} bot",
										})}
									</span>
								) : null}
							</div>
						</div>
					</button>
				);
			})}
		</div>
	);
}
