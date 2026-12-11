"use client";

import { useTranslation } from "@flow-like/locales";
import { APP_TYPE_META, APP_TYPE_ORDER, appTypeMeta } from "../../lib/app-type";
import type { IAppType } from "../../lib/schema/app/app";
import { AppTypeMark } from "./app-type-mark";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "./select";

export function AppTypeSelect({
	id,
	value,
	disabled,
	onValueChange,
}: Readonly<{
	id?: string;
	value?: IAppType | null;
	disabled?: boolean;
	onValueChange: (value: IAppType | null) => void;
}>) {
	const { t } = useTranslation("settings");
	const { t: storeT } = useTranslation("store");
	const label = (type?: IAppType | null) =>
		type
			? storeT(`exploreAppType${type}`, appTypeMeta(type).label)
			: t("unclassified", "Unclassified");
	const SelectedTypeIcon = appTypeMeta(value).icon;
	return (
		<Select
			value={value ?? "unset"}
			disabled={disabled}
			onValueChange={(next) => {
				if (!disabled)
					onValueChange(next === "unset" ? null : (next as IAppType));
			}}
		>
			<SelectTrigger id={id}>
				<SelectValue placeholder={t("chooseAType", "Choose a type")}>
					<span className="flex items-center gap-2">
						<AppTypeMark
							type={value}
							size={24}
							hideBadge
							background="var(--primary)"
							fallback={
								<SelectedTypeIcon className="size-3.5 text-primary-foreground" />
							}
						/>
						{label(value)}
					</span>
				</SelectValue>
			</SelectTrigger>
			<SelectContent className="max-w-[calc(100vw-1rem)]">
				<SelectItem value="unset" className="group">
					<span className="text-muted-foreground group-data-[highlighted]:text-accent-foreground">
						{t("unclassified", "Unclassified")}
					</span>
				</SelectItem>
				{APP_TYPE_ORDER.map((type) => {
					const meta = APP_TYPE_META[type];
					const Icon = meta.icon;
					return (
						<SelectItem key={type} value={type} className="group">
							<span className="flex items-center gap-3 py-1">
								<AppTypeMark
									type={type}
									size={32}
									hideBadge
									background="var(--primary)"
									fallback={<Icon className="size-4 text-primary-foreground" />}
								/>
								<span className="flex min-w-0 max-w-72 flex-col gap-0.5">
									<span>{label(type)}</span>
									<span className="text-xs font-normal text-muted-foreground group-data-[highlighted]:text-accent-foreground">
										{meta.description}
									</span>
								</span>
							</span>
						</SelectItem>
					);
				})}
			</SelectContent>
		</Select>
	);
}
