"use client";
import { useTranslation } from "@flow-like/locales";
import type { TFunction } from "i18next";
import {
	ChevronLeft,
	ChevronRight,
	Rows3,
	SearchIcon,
	Table2,
	XIcon,
} from "lucide-react";
import {
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useState,
} from "react";
import {
	formatAbsoluteDateTime,
	formatCalendarDate,
	looksLikeTemporalName,
	parseTemporalValue,
} from "../../../lib/date";
import { cn } from "../../../lib/utils";
import { Button } from "../../ui/button";
import { Input } from "../../ui/input";
import {
	type LanceField,
	resolveTemporalCell,
	resolveUserCell,
} from "../../ui/lance-viewer";
import {
	Sheet,
	SheetContent,
	SheetDescription,
	SheetFooter,
	SheetHeader,
	SheetTitle,
} from "../../ui/sheet";
import { UserInlineTag } from "../../ui/user-identity";

/** Below this width a table reads as cards; a grid needs more room than a phone or the bot panel has. */
export const COMPACT_TABLE_WIDTH = 560;

export type TableLayout = "cards" | "grid";

type Row = Record<string, unknown>;

const useBrowserLayoutEffect =
	typeof window === "undefined" ? useEffect : useLayoutEffect;

/** Whether the element is narrower than `threshold`; false until it has been measured. */
export function useCompactWidth(threshold = COMPACT_TABLE_WIDTH) {
	const [node, setNode] = useState<HTMLElement | null>(null);
	const [narrow, setNarrow] = useState(false);
	useBrowserLayoutEffect(() => {
		if (!node) return;
		const measure = (width: number) => {
			if (width > 0) setNarrow(width < threshold);
		};
		measure(node.getBoundingClientRect().width);
		if (typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver((entries) => {
			for (const entry of entries) measure(entry.contentRect.width);
		});
		observer.observe(node);
		return () => observer.disconnect();
	}, [node, threshold]);
	return [setNode, narrow] as const;
}

const SKIPPED_KINDS = new Set<LanceField["kind"]>([
	"vector",
	"binary",
	"geometry",
	"array",
	"object",
]);
const TITLE_NAMES = [
	"name",
	"title",
	"label",
	"display_name",
	"full_name",
	"vendor",
	"customer",
	"company",
	"subject",
	"email",
];
const AMOUNT_NAMES = [
	"amount",
	"total",
	"revenue",
	"price",
	"cost",
	"value",
	"balance",
	"sum",
	"quantity",
	"count",
];

const nameKey = (field: LanceField) => field.name.toLowerCase();

function isIdLike(field: LanceField, primaryKey?: string) {
	const name = nameKey(field);
	return (
		field.name === primaryKey ||
		name === "id" ||
		name === "uuid" ||
		/(^|_)(id|uuid|key)$/.test(name)
	);
}

function isTemporalField(field: LanceField) {
	return field.kind === "date" || looksLikeTemporalName(field.name);
}

function rankByNames(fields: LanceField[], names: string[]) {
	for (const wanted of names) {
		const exact = fields.find((field) => nameKey(field) === wanted);
		if (exact) return exact;
	}
	for (const wanted of names) {
		const suffixed = fields.find((field) =>
			nameKey(field).endsWith(`_${wanted}`),
		);
		if (suffixed) return suffixed;
	}
	return undefined;
}

export interface CardFields {
	title?: LanceField;
	/** Up to two short facts for the line under the title. */
	facts: LanceField[];
	/** The figure at the right of the card. */
	amount?: LanceField;
}

/** Which columns a card shows: the row's name, two short facts and one figure. */
export function pickCardFields(
	fields: readonly LanceField[],
	primaryKey?: string,
): CardFields {
	const shown = fields.filter((field) => !SKIPPED_KINDS.has(field.kind));
	const strings = shown.filter((field) => field.kind === "string");
	const title =
		rankByNames(strings, TITLE_NAMES) ??
		strings.find(
			(field) => !isIdLike(field, primaryKey) && !isTemporalField(field),
		) ??
		strings[0] ??
		shown[0];
	const numbers = shown.filter(
		(field) =>
			field.kind === "number" &&
			field !== title &&
			!isIdLike(field, primaryKey) &&
			!isTemporalField(field),
	);
	const amount = rankByNames(numbers, AMOUNT_NAMES) ?? numbers[0];
	const rest = shown.filter((field) => field !== title && field !== amount);
	const date = rest.find(isTemporalField);
	const short =
		rest.find(
			(field) =>
				field !== date &&
				field.kind === "string" &&
				isIdLike(field, primaryKey) === false,
		) ?? rest.find((field) => field !== date && field.kind !== "boolean");
	const facts = [short, date].filter((field): field is LanceField =>
		Boolean(field),
	);
	return { title, facts, amount };
}

export function fieldLabel(field: LanceField) {
	return field.columnMetadata?.display_name || field.name;
}

const numberFormat = new Intl.NumberFormat(undefined, {
	maximumFractionDigits: 2,
});
const shortDateFormat = new Intl.DateTimeFormat(undefined, {
	dateStyle: "medium",
});

/** A cell as text: short for a card, complete for the record view. */
export function cellText(
	field: LanceField,
	value: unknown,
	t: TFunction<"settings">,
	detail: "short" | "full" = "short",
): string {
	if (value === null || value === undefined) return "";
	const temporal = resolveTemporalCell(field, value);
	if (temporal) {
		const date = parseTemporalValue(value, temporal.unit);
		if (date) {
			if (temporal.unit === "day")
				return formatCalendarDate(date, detail === "full" ? "full" : "medium");
			return detail === "full"
				? formatAbsoluteDateTime(date)
				: shortDateFormat.format(date);
		}
	}
	switch (field.kind) {
		case "boolean":
			return value ? t("yes", "Yes") : t("no", "No");
		case "number": {
			const numeric = typeof value === "bigint" ? Number(value) : value;
			return typeof numeric === "number" && Number.isFinite(numeric)
				? numberFormat.format(numeric)
				: String(value);
		}
		case "vector":
			return t("vectorDimensions", "{{count}}-dimension vector", {
				count:
					field.dims ??
					(Array.isArray(value) ? value.length : Object.keys(value).length),
			});
		case "binary":
			return t("binaryData", "Binary data");
		default:
			if (typeof value === "string") return value;
			try {
				return JSON.stringify(value, null, detail === "full" ? 2 : undefined);
			} catch {
				return String(value);
			}
	}
}

function rowMatches(row: Row, fields: readonly LanceField[], query: string) {
	return fields.some((field) => {
		const value = row[field.name];
		if (value === null || value === undefined) return false;
		if (typeof value !== "string" && typeof value !== "number") return false;
		return String(value).toLowerCase().includes(query);
	});
}

/** Cards or the full grid; a segmented pair of icon buttons. */
export function TableLayoutSwitch({
	value,
	onChange,
}: Readonly<{ value: TableLayout; onChange: (layout: TableLayout) => void }>) {
	const { t } = useTranslation("settings");
	const options: { layout: TableLayout; label: string; icon: typeof Rows3 }[] =
		[
			{ layout: "cards", label: t("tableCardsView", "Cards"), icon: Rows3 },
			{ layout: "grid", label: t("tableGridView", "Grid"), icon: Table2 },
		];
	return (
		<fieldset className="m-0 flex min-w-0 shrink-0 items-center rounded-lg border bg-muted/40 p-0.5">
			<legend className="sr-only">{t("tableLayout", "Show rows as")}</legend>
			{options.map(({ layout, label, icon: Icon }) => (
				<Button
					key={layout}
					type="button"
					variant="ghost"
					size="icon"
					aria-pressed={value === layout}
					aria-label={label}
					title={label}
					className={cn(
						"size-8 rounded-md text-muted-foreground",
						value === layout && "bg-background text-foreground shadow-xs",
					)}
					onClick={() => onChange(layout)}
				>
					<Icon className="size-4" aria-hidden />
				</Button>
			))}
		</fieldset>
	);
}

export interface TableRowCardsProps {
	fields: readonly LanceField[];
	primaryKey?: string;
	rows: readonly Row[];
	total?: number;
	page: number;
	pageSize: number;
	loading?: boolean;
	onPageChange: (page: number) => void;
	onOpenRow: (row: Row) => void;
}

/** The rows of one page as a list of cards, with a filter over that page and paging below. */
export function TableRowCards({
	fields,
	primaryKey,
	rows,
	total,
	page,
	pageSize,
	loading,
	onPageChange,
	onOpenRow,
}: Readonly<TableRowCardsProps>) {
	const { t } = useTranslation("settings");
	const [query, setQuery] = useState("");
	const card = useMemo(
		() => pickCardFields(fields, primaryKey),
		[fields, primaryKey],
	);
	const needle = query.trim().toLowerCase();
	const visible = useMemo(
		() =>
			needle ? rows.filter((row) => rowMatches(row, fields, needle)) : rows,
		[rows, fields, needle],
	);
	const count = total ?? rows.length;
	const from = count === 0 ? 0 : (page - 1) * pageSize + 1;
	const to = Math.min(count, (page - 1) * pageSize + rows.length);
	const pages = Math.max(1, Math.ceil(count / pageSize));
	const rowKey = useCallback(
		(row: Row, index: number) => {
			const key = primaryKey ? row[primaryKey] : undefined;
			return typeof key === "string" || typeof key === "number"
				? `k:${key}`
				: `i:${(page - 1) * pageSize + index}`;
		},
		[primaryKey, page, pageSize],
	);

	return (
		<div className="flex min-h-0 flex-1 flex-col gap-3">
			{rows.length > 0 && (
				<div className="relative shrink-0">
					<SearchIcon
						className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground"
						aria-hidden
					/>
					<Input
						value={query}
						onChange={(event) => setQuery(event.target.value)}
						placeholder={t("filterRowsOnThisPage", "Filter rows on this page…")}
						aria-label={t("filterRowsOnThisPage", "Filter rows on this page…")}
						className="h-10 rounded-xl pr-9 pl-9"
					/>
					{query && (
						<Button
							type="button"
							variant="ghost"
							size="icon"
							className="absolute right-1 top-1/2 size-8 -translate-y-1/2"
							aria-label={t("clearFilter", "Clear filter")}
							onClick={() => setQuery("")}
						>
							<XIcon className="size-4" aria-hidden />
						</Button>
					)}
				</div>
			)}
			<div className="min-h-0 flex-1 overflow-y-auto overscroll-contain">
				{visible.length > 0 ? (
					<ul
						aria-label={t("tableRows", "Rows")}
						aria-busy={loading || undefined}
						className={cn(
							"flex flex-col divide-y divide-border overflow-hidden rounded-xl border bg-card",
							loading && "opacity-60",
						)}
					>
						{visible.map((row, index) => (
							<li key={rowKey(row, index)}>
								<RowCard row={row} card={card} t={t} onOpen={onOpenRow} />
							</li>
						))}
					</ul>
				) : (
					<p className="px-1 py-8 text-center text-sm text-muted-foreground">
						{needle
							? t("noRowsMatchFilter", "No rows match “{{filter}}”.", {
									filter: query.trim(),
								})
							: count === 0
								? t("tableHasNoRows", "This table has no rows yet.")
								: t("noRowsOnPage", "No rows on this page.")}
					</p>
				)}
				{count > pageSize && (
					<nav
						aria-label={t("tablePages", "Pages")}
						className="flex items-center justify-between gap-2 px-1 pt-3 pb-1"
					>
						<span className="text-[0.8125rem] tabular-nums text-muted-foreground">
							{t("rowRangeOfTotal", "{{from}}–{{to}} of {{total}}", {
								from: from.toLocaleString(),
								to: to.toLocaleString(),
								total: count.toLocaleString(),
							})}
						</span>
						<div className="flex items-center gap-1">
							<Button
								type="button"
								variant="outline"
								size="icon"
								className="size-9 rounded-full"
								aria-label={t("previousPage", "Previous page")}
								disabled={page <= 1 || loading}
								onClick={() => onPageChange(page - 1)}
							>
								<ChevronLeft className="size-4" aria-hidden />
							</Button>
							<Button
								type="button"
								variant="outline"
								size="icon"
								className="size-9 rounded-full"
								aria-label={t("nextPage", "Next page")}
								disabled={page >= pages || loading}
								onClick={() => onPageChange(page + 1)}
							>
								<ChevronRight className="size-4" aria-hidden />
							</Button>
						</div>
					</nav>
				)}
			</div>
		</div>
	);
}

function RowCard({
	row,
	card,
	t,
	onOpen,
}: Readonly<{
	row: Row;
	card: CardFields;
	t: TFunction<"settings">;
	onOpen: (row: Row) => void;
}>) {
	const title = card.title ? cellText(card.title, row[card.title.name], t) : "";
	const facts = card.facts
		.map((field) => cellText(field, row[field.name], t))
		.filter(Boolean);
	const amount = card.amount
		? cellText(card.amount, row[card.amount.name], t)
		: "";
	return (
		<button
			type="button"
			className="flex min-h-13 w-full items-center gap-3 px-3.5 py-2.5 text-left transition-colors hover:bg-muted/50 focus-visible:bg-muted/50 focus-visible:outline-none"
			onClick={() => onOpen(row)}
		>
			<span className="flex min-w-0 flex-1 flex-col">
				<span className="truncate text-[0.9375rem] leading-snug font-medium">
					{title || (
						<span className="text-muted-foreground">
							{t("untitledRow", "Untitled row")}
						</span>
					)}
				</span>
				{facts.length > 0 && (
					<span className="mt-0.5 truncate text-[0.8125rem] leading-snug text-muted-foreground">
						{facts.join(" · ")}
					</span>
				)}
			</span>
			{amount && (
				<span className="shrink-0 text-right text-[0.9375rem] tabular-nums">
					{amount}
				</span>
			)}
		</button>
	);
}

/** Every field of one row, read-only; editing stays in the grid. */
export function TableRecordSheet({
	row,
	fields,
	primaryKey,
	tableName,
	onOpenChange,
	onOpenGrid,
}: Readonly<{
	row: Row | null;
	fields: readonly LanceField[];
	primaryKey?: string;
	tableName: string;
	onOpenChange: (open: boolean) => void;
	onOpenGrid: () => void;
}>) {
	const { t } = useTranslation("settings");
	const card = useMemo(
		() => pickCardFields(fields, primaryKey),
		[fields, primaryKey],
	);
	const title =
		row && card.title ? cellText(card.title, row[card.title.name], t) : "";
	return (
		<Sheet open={row !== null} onOpenChange={onOpenChange}>
			<SheetContent
				side="bottom"
				className="max-h-[85dvh] gap-0 rounded-t-2xl"
				aria-describedby={undefined}
			>
				<SheetHeader className="pr-12">
					<SheetTitle className="truncate text-lg">
						{title || t("untitledRow", "Untitled row")}
					</SheetTitle>
					<SheetDescription className="truncate">{tableName}</SheetDescription>
				</SheetHeader>
				{row && (
					<dl className="mx-4 flex min-h-0 flex-col divide-y divide-border overflow-y-auto overscroll-contain rounded-xl border bg-card">
						{fields.map((field) => (
							<RecordField
								key={field.name}
								field={field}
								value={row[field.name]}
								t={t}
							/>
						))}
					</dl>
				)}
				<SheetFooter>
					<Button type="button" variant="outline" onClick={onOpenGrid}>
						<Table2 className="size-4" aria-hidden />
						{t("openInGrid", "Open in grid")}
					</Button>
				</SheetFooter>
			</SheetContent>
		</Sheet>
	);
}

function RecordField({
	field,
	value,
	t,
}: Readonly<{ field: LanceField; value: unknown; t: TFunction<"settings"> }>) {
	const userId = resolveUserCell(field, value);
	const text = cellText(field, value, t, "full");
	const block = field.kind === "object" || field.kind === "array";
	return (
		<div className="flex flex-col gap-0.5 px-3.5 py-2.5">
			<dt className="text-[0.8125rem] text-muted-foreground">
				{fieldLabel(field)}
			</dt>
			<dd className="min-w-0 text-[0.9375rem] leading-snug">
				{value === null || value === undefined ? (
					<span className="text-muted-foreground">—</span>
				) : userId ? (
					<UserInlineTag userId={userId} />
				) : block ? (
					<pre className="max-h-48 overflow-auto rounded-md bg-muted/50 p-2 font-mono text-xs whitespace-pre-wrap wrap-break-word">
						{text}
					</pre>
				) : (
					<span className="whitespace-pre-wrap wrap-break-word">{text}</span>
				)}
			</dd>
		</div>
	);
}
