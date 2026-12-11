"use client";

import { useTranslation } from "@flow-like/locales";
import { CheckIcon, ChevronsUpDownIcon } from "lucide-react";
import { useState } from "react";
import { useAppCategoryLabel } from "../../lib/app-category";
import { APP_CATEGORY_ORDER, categoryIcon } from "../../lib/category-meta";
import type { IAppCategory } from "../../lib/schema/app/app-search-query";
import { cn } from "../../lib/utils";
import { Button } from "./button";
import {
	Command,
	CommandEmpty,
	CommandGroup,
	CommandInput,
	CommandItem,
	CommandList,
} from "./command";
import { Popover, PopoverContent, PopoverTrigger } from "./popover";

export function AppCategorySelect({
	id,
	label,
	value,
	onValueChange,
	disabled,
	allowNone = false,
}: Readonly<{
	id?: string;
	label: string;
	value?: IAppCategory | null;
	onValueChange: (value: IAppCategory | null) => void;
	disabled?: boolean;
	allowNone?: boolean;
}>) {
	const { t } = useTranslation("store");
	const { t: settingsT } = useTranslation("settings");
	const categoryLabel = useAppCategoryLabel();
	const [open, setOpen] = useState(false);
	const Icon = categoryIcon(value);
	const selectedLabel = value
		? categoryLabel(value)
		: settingsT("none", "None");
	const select = (category: IAppCategory | null) => {
		if (disabled) return;
		onValueChange(category);
		setOpen(false);
	};

	return (
		<Popover open={open} onOpenChange={setOpen}>
			<PopoverTrigger asChild>
				<Button
					id={id}
					type="button"
					variant="outline"
					aria-expanded={open}
					aria-label={`${label}: ${selectedLabel}`}
					disabled={disabled}
					className="w-full min-w-0 justify-between font-normal"
				>
					<span className="flex min-w-0 items-center gap-2">
						<Icon
							className="size-4 shrink-0 text-muted-foreground"
							aria-hidden="true"
						/>
						<span className="truncate">{selectedLabel}</span>
					</span>
					<ChevronsUpDownIcon
						className="size-4 shrink-0 opacity-50"
						aria-hidden="true"
					/>
				</Button>
			</PopoverTrigger>
			<PopoverContent
				align="start"
				className="w-(--radix-popover-trigger-width) min-w-64 max-w-[calc(100vw-2rem)] p-0"
			>
				<Command>
					<CommandInput
						aria-label={t("searchCategories", "Search categories...")}
						placeholder={t("searchCategories", "Search categories...")}
					/>
					<CommandList>
						<CommandEmpty>
							{t("noCategoriesFound", "No categories found")}
						</CommandEmpty>
						<CommandGroup>
							{allowNone && (
								<CommandItem
									value="none"
									keywords={[settingsT("none", "None")]}
									onSelect={() => select(null)}
								>
									<CheckIcon
										className={cn("size-4", value && "opacity-0")}
										aria-hidden="true"
									/>
									{settingsT("none", "None")}
								</CommandItem>
							)}
							{APP_CATEGORY_ORDER.map((category) => {
								const CategoryIcon = categoryIcon(category);
								return (
									<CommandItem
										key={category}
										value={category}
										keywords={[categoryLabel(category)]}
										onSelect={() => select(category)}
									>
										<CategoryIcon className="size-4" aria-hidden="true" />
										{categoryLabel(category)}
										<CheckIcon
											className={cn(
												"ml-auto size-4",
												value !== category && "opacity-0",
											)}
											aria-hidden="true"
										/>
									</CommandItem>
								);
							})}
						</CommandGroup>
					</CommandList>
				</Command>
			</PopoverContent>
		</Popover>
	);
}
