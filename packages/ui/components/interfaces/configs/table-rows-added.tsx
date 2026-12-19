"use client";

import { useTranslation } from "@flow-like/locales";
import { useMemo } from "react";
import { useInvoke } from "../../../hooks/use-invoke";
import { useBackend } from "../../../state/backend-state";
import {
	Label,
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "../../ui";
import type { IConfigInterfaceProps } from "../interfaces";

/** The saved table stays selectable even when the list no longer has it. */
export function tableChoices(
	tables: readonly string[] | undefined,
	saved: string,
): string[] {
	const names = new Set(tables ?? []);
	if (saved) names.add(saved);
	return [...names].sort((a, b) => a.localeCompare(b));
}

export function TableRowsAddedConfig({
	appId,
	config,
	isEditing,
	onConfigUpdate,
}: IConfigInterfaceProps) {
	const { t } = useTranslation("interfaces");
	const backend = useBackend();
	const tables = useInvoke(
		backend.dbState.listTables,
		backend.dbState,
		[appId],
		!!appId,
	);
	const saved = typeof config?.table === "string" ? config.table : "";
	const choices = useMemo(
		() => tableChoices(tables.data, saved),
		[tables.data, saved],
	);

	const selectTable = (table: string) =>
		onConfigUpdate({
			...config,
			sink_type: "table_rows_added",
			table,
		});

	return (
		<div className="w-full space-y-3">
			<Label htmlFor="table_rows_added_table">
				{t("tableRowsAddedTable", "Table")}
			</Label>
			<Select
				value={saved || undefined}
				onValueChange={selectTable}
				disabled={!isEditing || tables.isLoading}
			>
				<SelectTrigger id="table_rows_added_table" className="w-full">
					<SelectValue
						placeholder={
							tables.isLoading
								? t("tableRowsAddedLoading", "Loading tables…")
								: t("tableRowsAddedChoose", "Choose a table")
						}
					/>
				</SelectTrigger>
				<SelectContent>
					{choices.map((table) => (
						<SelectItem key={table} value={table}>
							{table}
						</SelectItem>
					))}
				</SelectContent>
			</Select>
			{tables.isError && (
				<p className="text-sm text-destructive">
					{t(
						"tableRowsAddedListFailed",
						"The tables of this app could not be loaded.",
					)}
				</p>
			)}
			{!tables.isLoading && !tables.isError && choices.length === 0 && (
				<p className="text-sm text-muted-foreground">
					{t(
						"tableRowsAddedNoTables",
						"This app has no tables yet. Create one in the Data Studio first.",
					)}
				</p>
			)}
			<p className="text-sm text-muted-foreground">
				{t(
					"tableRowsAddedHint",
					"Rows that flows append to this table, or that someone adds in the Data Studio, start this event on the server. Updates, deletes and upserts do not. Rows a run of this event adds never start it again, and additions made during a run start one follow-up run when it ends.",
				)}
			</p>
		</div>
	);
}
