"use client";

import {
	DndContext,
	type DragEndEvent,
	KeyboardSensor,
	PointerSensor,
	closestCenter,
	useSensor,
	useSensors,
} from "@dnd-kit/core";
import {
	SortableContext,
	arrayMove,
	horizontalListSortingStrategy,
	sortableKeyboardCoordinates,
	useSortable,
	verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { i18n as i18next, useTranslation } from "@flow-like/locales";
import {
	ArrowDownIcon,
	ArrowUpDownIcon,
	ArrowUpIcon,
	CheckIcon,
	ColumnsIcon,
	CopyIcon,
	DownloadIcon,
	EyeIcon,
	EyeOffIcon,
	FilterIcon,
	GripVerticalIcon,
	SearchIcon,
	WrapTextIcon,
	XIcon,
} from "lucide-react";
import * as React from "react";

import { cn, sanitizeImageUrl } from "../../../lib/utils";
import {
	Button,
	Checkbox,
	Input,
	Popover,
	PopoverContent,
	PopoverTrigger,
	Tooltip,
	TooltipContent,
	TooltipTrigger,
} from "../../ui/index";

interface TableViewerProps {
	data: string[][];
	children?: React.ReactNode;
	className?: string;
	appearance?: "default" | "chat";
	/** Cell content keeps its original row index when the text data is sorted. */
	richCells?: readonly (readonly TableViewerCell[])[];
}

export interface TableViewerCell {
	content: React.ReactNode;
	align?: "left" | "center" | "right" | "justify";
}

type SortDirection = "asc" | "desc" | null;

interface ColumnFilter {
	column: number;
	value: string;
}

function tableToCSV(data: string[][]): string {
	return data
		.map((row) =>
			row
				.map((cell) => {
					if (cell.includes(",") || cell.includes('"') || cell.includes("\n")) {
						return `"${cell.replace(/"/g, '""')}"`;
					}
					return cell;
				})
				.join(","),
		)
		.join("\n");
}

function tableToMarkdown(data: string[][]): string {
	if (data.length === 0) return "";
	const header = data[0];
	const separator = header.map(() => "---");
	const body = data.slice(1);
	return [
		`| ${header.join(" | ")} |`,
		`| ${separator.join(" | ")} |`,
		...body.map((row) => `| ${row.join(" | ")} |`),
	].join("\n");
}

async function downloadCSV(data: string[][], filename = "table.csv") {
	const csv = tableToCSV(data);

	// Check if we're in Tauri environment
	if (typeof window !== "undefined" && "__TAURI__" in window) {
		try {
			const { save } = await import("@tauri-apps/plugin-dialog");
			const { writeTextFile } = await import("@tauri-apps/plugin-fs");

			const filePath = await save({
				canCreateDirectories: true,
				title: i18next.t("saveCsv", "Save CSV"),
				defaultPath: filename,
				filters: [{ name: "CSV", extensions: ["csv"] }],
			});

			if (filePath) {
				await writeTextFile(filePath, csv);
				return;
			}
			// User cancelled, don't fall through
			return;
		} catch (e) {
			console.warn("Tauri save failed, using fallback:", e);
			// Fall through to data URL download
		}
	}

	// Universal fallback using data URL (works in both browser and Tauri webview)
	const dataUrl = `data:text/csv;charset=utf-8,${encodeURIComponent(csv)}`;
	const link = document.createElement("a");
	link.href = dataUrl;
	link.download = filename;
	link.style.display = "none";
	document.body.appendChild(link);
	link.click();
	document.body.removeChild(link);
}

// Renders cell content with support for markdown images and links
function CellContent({ content }: { content: string }) {
	const parts = React.useMemo(() => {
		const result: React.ReactNode[] = [];
		let lastIndex = 0;
		let key = 0;

		// Combined regex to match both images and links
		const combinedRegex = /(!?\[([^\]]*)\]\(([^)]+)\))/g;
		let match: RegExpExecArray | null;

		while ((match = combinedRegex.exec(content)) !== null) {
			// Add text before the match
			if (match.index > lastIndex) {
				result.push(
					<span key={key++}>{content.slice(lastIndex, match.index)}</span>,
				);
			}

			const fullMatch = match[1];
			const isImage = fullMatch.startsWith("!");
			const altOrText = match[2];
			const url = match[3];

			if (isImage) {
				const sanitizedUrl = sanitizeImageUrl(url, "");
				if (sanitizedUrl) {
					result.push(
						<img
							key={key++}
							src={sanitizedUrl}
							alt={altOrText}
							className="max-h-24 max-w-[200px] rounded object-contain inline-block align-middle"
							loading="lazy"
						/>,
					);
				} else {
					// If URL is not safe, show alt text
					result.push(<span key={key++}>[{altOrText || "image"}]</span>);
				}
			} else {
				result.push(
					<a
						key={key++}
						href={url}
						target="_blank"
						rel="noopener noreferrer"
						className="text-primary hover:underline"
					>
						{altOrText}
					</a>,
				);
			}

			lastIndex = match.index + fullMatch.length;
		}

		// Add remaining text
		if (lastIndex < content.length) {
			result.push(<span key={key++}>{content.slice(lastIndex)}</span>);
		}

		return result.length > 0 ? result : content;
	}, [content]);

	return <>{parts}</>;
}

// Sortable column item for the popover list
function SortableColumnItem({
	colIdx,
	header,
	isHidden,
	onToggleVisibility,
}: {
	colIdx: number;
	header: string;
	isHidden: boolean;
	onToggleVisibility: () => void;
}) {
	const { t } = useTranslation("common");
	const {
		attributes,
		listeners,
		setNodeRef,
		transform,
		transition,
		isDragging,
	} = useSortable({
		id: `col-${colIdx}`,
	});

	const style: React.CSSProperties = {
		transform: transform ? CSS.Transform.toString(transform) : undefined,
		transition,
	};

	return (
		<div
			ref={setNodeRef}
			style={style}
			className={cn(
				"flex items-center gap-2 px-1 py-0.5 rounded hover:bg-muted/50",
				isDragging && "opacity-50 bg-muted",
			)}
		>
			<GripVerticalIcon
				className="h-3 w-3 text-muted-foreground shrink-0 cursor-grab"
				{...attributes}
				{...listeners}
			/>
			<Checkbox
				id={`col-visibility-${colIdx}`}
				checked={!isHidden}
				onCheckedChange={onToggleVisibility}
				className="h-3.5 w-3.5"
			/>
			<label
				htmlFor={`col-visibility-${colIdx}`}
				className="text-xs flex-1 truncate cursor-pointer"
				title={header || t("columnVal", "Column {{val}}", { val: colIdx + 1 })}
			>
				{header || t("columnVal", "Column {{val}}", { val: colIdx + 1 })}
			</label>
			{isHidden ? (
				<EyeOffIcon className="h-3 w-3 text-muted-foreground shrink-0" />
			) : (
				<EyeIcon className="h-3 w-3 text-muted-foreground shrink-0" />
			)}
		</div>
	);
}

// Sortable table header cell
function SortableHeaderCell({
	colIdx,
	header,
	sortColumn,
	sortDirection,
	onSort,
	appearance = "default",
	cell,
	align,
}: {
	colIdx: number;
	header: string;
	sortColumn: number | null;
	sortDirection: SortDirection;
	onSort: (colIdx: number) => void;
	appearance?: "default" | "chat";
	cell?: TableViewerCell;
	align?: TableViewerCell["align"];
}) {
	const { t } = useTranslation("common");
	const {
		attributes,
		listeners,
		setNodeRef,
		transform,
		transition,
		isDragging,
	} = useSortable({
		id: `col-${colIdx}`,
	});

	const style: React.CSSProperties = {
		transform: transform ? CSS.Transform.toString(transform) : undefined,
		transition,
		textAlign: align,
	};
	const label = header || t("columnVal", "Column {{val}}", { val: colIdx + 1 });
	const activeDirection = sortColumn === colIdx ? sortDirection : null;

	if (appearance === "chat") {
		return (
			<th
				ref={setNodeRef}
				style={style}
				scope="col"
				aria-sort={
					activeDirection === "asc"
						? "ascending"
						: activeDirection === "desc"
							? "descending"
							: "none"
				}
				data-slot="table-header-cell"
				className={cn(
					"group/header px-3 py-2.5 align-bottom font-semibold",
					isDragging && "opacity-50",
				)}
			>
				<div
					className={cn(
						"flex items-center gap-1",
						align === "right" && "justify-end",
						align === "center" && "justify-center",
					)}
				>
					<button
						type="button"
						{...attributes}
						{...listeners}
						aria-label={`Reorder ${label} column`}
						className={cn(
							"shrink-0 cursor-grab rounded p-0.5 text-muted-foreground opacity-0 transition-opacity hover:text-foreground group-hover/header:opacity-100 group-focus-within/header:opacity-100 focus-visible:outline-2 focus-visible:outline-ring [@media(hover:none)]:opacity-60",
							align === "right" ? "order-1" : "order-3",
						)}
					>
						<GripVerticalIcon className="size-3" />
					</button>
					<div
						data-slot="table-cell-content"
						className={cn("min-w-0", align === "right" ? "order-3" : "order-1")}
					>
						{cell?.content ?? label}
					</div>
					<button
						type="button"
						aria-label={`Sort by ${label}`}
						onClick={() => onSort(colIdx)}
						className={cn(
							"order-2 shrink-0 rounded p-0.5 text-muted-foreground transition-opacity hover:text-foreground focus-visible:opacity-100 focus-visible:outline-2 focus-visible:outline-ring",
							activeDirection
								? "opacity-100"
								: "opacity-0 group-hover/header:opacity-100 group-focus-within/header:opacity-100 [@media(hover:none)]:opacity-60",
						)}
					>
						{activeDirection === "asc" ? (
							<ArrowUpIcon className="size-3" />
						) : activeDirection === "desc" ? (
							<ArrowDownIcon className="size-3" />
						) : (
							<ArrowUpDownIcon className="size-3" />
						)}
					</button>
				</div>
			</th>
		);
	}

	return (
		<th
			ref={setNodeRef}
			style={style}
			className={cn(
				"text-left font-semibold px-2 py-1.5 hover:bg-muted/50 transition-colors whitespace-nowrap select-none",
				isDragging && "opacity-50 bg-muted",
			)}
		>
			<div className="flex items-center gap-1">
				<GripVerticalIcon
					className="h-3 w-3 text-muted-foreground/50 shrink-0 cursor-grab"
					{...attributes}
					{...listeners}
				/>
				<span
					className="truncate max-w-[200px] cursor-pointer"
					title={
						header || t("columnVal", "Column {{val}}", { val: colIdx + 1 })
					}
					onClick={() => onSort(colIdx)}
				>
					{header || t("columnVal", "Column {{val}}", { val: colIdx + 1 })}
				</span>
				{sortColumn === colIdx ? (
					sortDirection === "asc" ? (
						<ArrowUpIcon className="h-3 w-3 text-primary shrink-0" />
					) : sortDirection === "desc" ? (
						<ArrowDownIcon className="h-3 w-3 text-primary shrink-0" />
					) : (
						<ArrowUpDownIcon className="h-3 w-3 text-muted-foreground/50 shrink-0" />
					)
				) : (
					<ArrowUpDownIcon className="h-3 w-3 text-muted-foreground/50 opacity-0 group-hover/table:opacity-100 shrink-0" />
				)}
			</div>
		</th>
	);
}

function useOverflowEdges(
	ref: React.RefObject<HTMLElement | null>,
	enabled: boolean,
) {
	React.useEffect(() => {
		const el = ref.current;
		if (!enabled || !el) return;
		const update = () => {
			const hiddenRight = el.scrollWidth - el.clientWidth - el.scrollLeft;
			el.toggleAttribute("data-overflow-start", el.scrollLeft > 1);
			el.toggleAttribute("data-overflow-end", hiddenRight > 1);
		};
		update();
		el.addEventListener("scroll", update, { passive: true });
		const resize =
			typeof ResizeObserver === "undefined" ? null : new ResizeObserver(update);
		resize?.observe(el);
		for (const child of el.children) resize?.observe(child);
		return () => {
			el.removeEventListener("scroll", update);
			resize?.disconnect();
		};
	}, [ref, enabled]);
}

export function TableViewer({
	data,
	children,
	className,
	appearance = "default",
	richCells,
}: TableViewerProps) {
	const { t } = useTranslation("common");
	const isChat = appearance === "chat";
	const scrollRef = React.useRef<HTMLDivElement>(null);
	useOverflowEdges(scrollRef, isChat);
	const [copied, setCopied] = React.useState(false);
	const [searchQuery, setSearchQuery] = React.useState("");
	const [sortColumn, setSortColumn] = React.useState<number | null>(null);
	const [sortDirection, setSortDirection] = React.useState<SortDirection>(null);
	const [columnFilters, setColumnFilters] = React.useState<ColumnFilter[]>([]);
	const [showFilters, setShowFilters] = React.useState(false);
	const [showColumns, setShowColumns] = React.useState(false);
	const [isExpanded, setIsExpanded] = React.useState(false);
	const [wrapCells, setWrapCells] = React.useState(isChat);
	const [expandedCells, setExpandedCells] = React.useState<Set<string>>(
		() => new Set(),
	);

	const hasHeader = data.length > 0;
	const headers = hasHeader ? data[0] : [];
	const rows = hasHeader ? data.slice(1) : [];
	const sourceRowIndexes = new Map(data.map((row, index) => [row, index]));
	const numericColumns = headers.map((_, column) => {
		const values = rows
			.map((row) => row[column]?.trim())
			.filter((value): value is string => Boolean(value));
		return (
			values.length > 0 &&
			values.every((value) =>
				/^(?:[€$£¥]\s*)?[-+−]?\d[\d\s.,'’]*(?:\s*(?:%|€|\$|£|¥|EUR|USD|GBP))?$/.test(
					value,
				),
			)
		);
	});

	// Column order and visibility state
	const [columnOrder, setColumnOrder] = React.useState<number[]>(() =>
		headers.map((_, i) => i),
	);
	const [hiddenColumns, setHiddenColumns] = React.useState<Set<number>>(
		() => new Set(),
	);

	// dnd-kit sensors
	const sensors = useSensors(
		useSensor(PointerSensor, {
			activationConstraint: {
				distance: 5,
			},
		}),
		useSensor(KeyboardSensor, {
			coordinateGetter: sortableKeyboardCoordinates,
		}),
	);

	// Reset column order when headers change
	React.useEffect(() => {
		setColumnOrder(headers.map((_, i) => i));
		setHiddenColumns(new Set());
		setExpandedCells(new Set());
	}, [headers.length]);

	// Visible columns in order
	const visibleColumns = React.useMemo(
		() => columnOrder.filter((idx) => !hiddenColumns.has(idx)),
		[columnOrder, hiddenColumns],
	);

	// Column IDs for dnd-kit (needs string IDs)
	const columnIds = React.useMemo(
		() => columnOrder.map((idx) => `col-${idx}`),
		[columnOrder],
	);

	const visibleColumnIds = React.useMemo(
		() => visibleColumns.map((idx) => `col-${idx}`),
		[visibleColumns],
	);

	// Apply search filter
	const searchedRows = React.useMemo(() => {
		if (!searchQuery.trim()) return rows;
		const query = searchQuery.toLowerCase();
		return rows.filter((row) =>
			row.some((cell) => cell.toLowerCase().includes(query)),
		);
	}, [rows, searchQuery]);

	// Apply column filters
	const filteredRows = React.useMemo(() => {
		if (columnFilters.length === 0) return searchedRows;
		return searchedRows.filter((row) =>
			columnFilters.every((filter) => {
				const cellValue = row[filter.column]?.toLowerCase() || "";
				return cellValue.includes(filter.value.toLowerCase());
			}),
		);
	}, [searchedRows, columnFilters]);

	// Apply sorting
	const sortedRows = React.useMemo(() => {
		if (sortColumn === null || sortDirection === null) return filteredRows;
		return [...filteredRows].sort((a, b) => {
			const aVal = a[sortColumn] || "";
			const bVal = b[sortColumn] || "";

			// Try numeric comparison first
			const aNum = Number.parseFloat(aVal);
			const bNum = Number.parseFloat(bVal);
			if (!isNaN(aNum) && !isNaN(bNum)) {
				return sortDirection === "asc" ? aNum - bNum : bNum - aNum;
			}

			// Fall back to string comparison
			const comparison = aVal.localeCompare(bVal);
			return sortDirection === "asc" ? comparison : -comparison;
		});
	}, [filteredRows, sortColumn, sortDirection]);

	const handleCopy = React.useCallback(
		(format: "csv" | "markdown") => {
			// Only export visible columns in order
			const visibleHeaders = visibleColumns.map((idx) => headers[idx]);
			const visibleRows = sortedRows.map((row) =>
				visibleColumns.map((idx) => row[idx]),
			);
			const exportData = [visibleHeaders, ...visibleRows];
			const text =
				format === "csv" ? tableToCSV(exportData) : tableToMarkdown(exportData);
			navigator.clipboard.writeText(text);
			setCopied(true);
			setTimeout(() => setCopied(false), 2000);
		},
		[headers, sortedRows, visibleColumns],
	);

	const handleDownload = React.useCallback(() => {
		// Only export visible columns in order
		const visibleHeaders = visibleColumns.map((idx) => headers[idx]);
		const visibleRows = sortedRows.map((row) =>
			visibleColumns.map((idx) => row[idx]),
		);
		const exportData = [visibleHeaders, ...visibleRows];
		downloadCSV(exportData);
	}, [headers, sortedRows, visibleColumns]);

	const handleColumnSort = React.useCallback((columnIndex: number) => {
		setSortColumn((prevCol) => {
			if (prevCol !== columnIndex) {
				setSortDirection("asc");
				return columnIndex;
			}
			// Toggle through: asc -> desc -> none
			setSortDirection((prevDir) => {
				if (prevDir === "asc") return "desc";
				if (prevDir === "desc") return null;
				return "asc";
			});
			return columnIndex;
		});
	}, []);

	const handleColumnFilter = React.useCallback(
		(columnIndex: number, value: string) => {
			setColumnFilters((prev) => {
				const existing = prev.findIndex((f) => f.column === columnIndex);
				if (!value.trim()) {
					return prev.filter((f) => f.column !== columnIndex);
				}
				if (existing >= 0) {
					const updated = [...prev];
					updated[existing] = { column: columnIndex, value };
					return updated;
				}
				return [...prev, { column: columnIndex, value }];
			});
		},
		[],
	);

	// Keyed by content, not row index, so expansion survives sorting/filtering
	const toggleCellExpanded = React.useCallback((cellKey: string) => {
		setExpandedCells((prev) => {
			const next = new Set(prev);
			if (next.has(cellKey)) {
				next.delete(cellKey);
			} else {
				next.add(cellKey);
			}
			return next;
		});
	}, []);

	const toggleColumnVisibility = React.useCallback(
		(columnIndex: number) => {
			setHiddenColumns((prev) => {
				const next = new Set(prev);
				if (next.has(columnIndex)) {
					next.delete(columnIndex);
				} else {
					// Don't hide if it's the last visible column
					if (next.size >= headers.length - 1) return prev;
					next.add(columnIndex);
				}
				return next;
			});
		},
		[headers.length],
	);

	// Handle drag end for column reordering (popover list)
	const handleColumnDragEnd = React.useCallback((event: DragEndEvent) => {
		const { active, over } = event;
		if (!over || active.id === over.id) return;

		const activeIdx = Number.parseInt(
			(active.id as string).replace("col-", ""),
			10,
		);
		const overIdx = Number.parseInt(
			(over.id as string).replace("col-", ""),
			10,
		);

		setColumnOrder((prev) => {
			const oldIndex = prev.indexOf(activeIdx);
			const newIndex = prev.indexOf(overIdx);
			return arrayMove(prev, oldIndex, newIndex);
		});
	}, []);

	// Handle drag end for header column reordering
	const handleHeaderDragEnd = React.useCallback((event: DragEndEvent) => {
		const { active, over } = event;
		if (!over || active.id === over.id) return;

		const activeIdx = Number.parseInt(
			(active.id as string).replace("col-", ""),
			10,
		);
		const overIdx = Number.parseInt(
			(over.id as string).replace("col-", ""),
			10,
		);

		setColumnOrder((prev) => {
			const oldIndex = prev.indexOf(activeIdx);
			const newIndex = prev.indexOf(overIdx);
			return arrayMove(prev, oldIndex, newIndex);
		});
	}, []);

	const resetColumns = React.useCallback(() => {
		setColumnOrder(headers.map((_, i) => i));
		setHiddenColumns(new Set());
	}, [headers]);

	const clearFilters = React.useCallback(() => {
		setSearchQuery("");
		setColumnFilters([]);
		setSortColumn(null);
		setSortDirection(null);
	}, []);

	const hasActiveFilters =
		searchQuery.trim() || columnFilters.length > 0 || sortColumn !== null;

	const hasColumnChanges =
		hiddenColumns.size > 0 || !columnOrder.every((col, idx) => col === idx);

	const resultCount = sortedRows.length;
	const totalCount = rows.length;
	const displayedRows =
		isChat && !isExpanded ? sortedRows.slice(0, 10) : sortedRows;

	return (
		<div
			className={cn(
				"group/table relative",
				isChat && "@container/table min-w-0 font-sans",
				className,
			)}
			data-fl-table-appearance={isChat ? "chat" : undefined}
			data-table-wrap={isChat ? wrapCells : undefined}
		>
			{/* Toolbar */}
			<div
				data-slot={isChat ? "table-toolbar" : undefined}
				className={cn(
					"flex items-center gap-1 mb-2 flex-wrap",
					isChat
						? "font-sans text-muted-foreground"
						: "opacity-0 transition-opacity group-hover/table:opacity-100 focus-within:opacity-100",
				)}
			>
				{/* Search */}
				<div className="relative">
					<SearchIcon className="absolute left-2 top-1/2 -translate-y-1/2 h-3 w-3 text-muted-foreground" />
					<Input
						type="text"
						placeholder="Search..."
						aria-label={isChat ? t("searchTable", "Search table") : undefined}
						value={searchQuery}
						onChange={(e) => setSearchQuery(e.target.value)}
						className={cn(
							"h-7 w-40 pl-7 text-xs",
							isChat &&
								"w-32 border-transparent bg-muted/35 shadow-none focus-visible:border-input @max-[480px]/table:w-24",
						)}
					/>
				</div>

				{/* Column Filters */}
				<Popover open={showFilters} onOpenChange={setShowFilters}>
					<PopoverTrigger asChild>
						<Button
							variant={columnFilters.length > 0 ? "secondary" : "ghost"}
							size="sm"
							className="h-7 px-2 text-xs"
						>
							<FilterIcon className="h-3 w-3 mr-1 @max-[480px]/table:mr-0" />
							<span className="@max-[480px]/table:sr-only">
								{t("filter", "Filter")}
							</span>
							{columnFilters.length > 0 && (
								<span className="ml-1 bg-primary text-primary-foreground rounded-full px-1.5 text-[10px]">
									{columnFilters.length}
								</span>
							)}
						</Button>
					</PopoverTrigger>
					<PopoverContent className="w-64 p-3" align="start">
						<div className="space-y-2">
							<div className="text-xs font-medium text-muted-foreground mb-2">
								{t("filterByColumn", "Filter by column")}
							</div>
							{headers.map((header, idx) => (
								<div key={idx} className="flex items-center gap-2">
									<span className="text-xs w-20 truncate" title={header}>
										{header || t("colVal", "Col {{val}}", { val: idx + 1 })}
									</span>
									<Input
										type="text"
										placeholder="Contains..."
										aria-label={
											isChat
												? `Filter ${header || `column ${idx + 1}`}`
												: undefined
										}
										value={
											columnFilters.find((f) => f.column === idx)?.value || ""
										}
										onChange={(e) => handleColumnFilter(idx, e.target.value)}
										className="h-6 text-xs flex-1"
									/>
								</div>
							))}
						</div>
					</PopoverContent>
				</Popover>

				{/* Column visibility and order */}
				<Popover open={showColumns} onOpenChange={setShowColumns}>
					<PopoverTrigger asChild>
						<Button
							variant={hasColumnChanges ? "secondary" : "ghost"}
							size="sm"
							className="h-7 px-2 text-xs"
						>
							<ColumnsIcon className="h-3 w-3 mr-1 @max-[480px]/table:mr-0" />
							<span className="@max-[480px]/table:sr-only">
								{t("columns", "Columns")}
							</span>
							{hiddenColumns.size > 0 && (
								<span className="ml-1 bg-muted-foreground text-muted rounded-full px-1.5 text-[10px]">
									{headers.length - hiddenColumns.size}/{headers.length}
								</span>
							)}
						</Button>
					</PopoverTrigger>
					<PopoverContent className="w-56 p-3" align="start">
						<div className="space-y-1">
							<div className="flex items-center justify-between mb-2">
								<span className="text-xs font-medium text-muted-foreground">
									{t("showhideReorder", "Show/hide & reorder")}
								</span>
								{hasColumnChanges && (
									<Button
										variant="ghost"
										size="sm"
										className="h-5 px-1 text-[10px]"
										onClick={resetColumns}
									>
										{t("reset", "Reset")}
									</Button>
								)}
							</div>
							<DndContext
								sensors={sensors}
								collisionDetection={closestCenter}
								onDragEnd={handleColumnDragEnd}
							>
								<SortableContext
									items={columnIds}
									strategy={verticalListSortingStrategy}
								>
									{columnOrder.map((colIdx) => (
										<SortableColumnItem
											key={colIdx}
											colIdx={colIdx}
											header={headers[colIdx]}
											isHidden={hiddenColumns.has(colIdx)}
											onToggleVisibility={() => toggleColumnVisibility(colIdx)}
										/>
									))}
								</SortableContext>
							</DndContext>
						</div>
					</PopoverContent>
				</Popover>

				{/* Wrap every cell instead of truncating */}
				<Tooltip>
					<TooltipTrigger asChild>
						<Button
							variant={wrapCells ? "secondary" : "ghost"}
							size="sm"
							className="h-7 px-2 text-xs"
							onClick={() => setWrapCells((prev) => !prev)}
							aria-pressed={isChat ? wrapCells : undefined}
						>
							<WrapTextIcon className="h-3 w-3 mr-1 @max-[480px]/table:mr-0" />
							<span className="@max-[480px]/table:sr-only">
								{t("wrap", "Wrap")}
							</span>
						</Button>
					</TooltipTrigger>
					<TooltipContent side="top">
						{isChat
							? wrapCells
								? t("keepCellTextOnOneLine", "Keep cell text on one line")
								: t("wrapCellText", "Wrap cell text")
							: wrapCells
								? t("truncateLongCells", "Truncate long cells")
								: t("showFullTextInEveryCell", "Show full text in every cell")}
					</TooltipContent>
				</Tooltip>

				{/* Clear filters */}
				{hasActiveFilters && (
					<Button
						variant="ghost"
						size="sm"
						className="h-7 px-2 text-xs"
						onClick={clearFilters}
					>
						<XIcon className="h-3 w-3 mr-1" />
						{t("clear", "Clear")}
					</Button>
				)}

				<div className="flex-1" />

				{/* Result count */}
				{hasActiveFilters && (
					<span className="text-xs text-muted-foreground">
						{t(
							"resultcountOfTotalcountRows",
							"{{resultCount}} of {{totalCount}} rows",
							{ resultCount, totalCount },
						)}
					</span>
				)}

				{/* Copy */}
				<Tooltip>
					<TooltipTrigger asChild>
						<Button
							variant="ghost"
							size="icon"
							className="h-7 w-7"
							onClick={() => handleCopy("markdown")}
							aria-label={
								isChat ? t("copyAsMarkdown", "Copy as Markdown") : undefined
							}
						>
							{copied ? (
								<CheckIcon className="h-3.5 w-3.5 text-green-500" />
							) : (
								<CopyIcon className="h-3.5 w-3.5" />
							)}
						</Button>
					</TooltipTrigger>
					<TooltipContent side="top">
						{t("copyAsMarkdown", "Copy as Markdown")}
					</TooltipContent>
				</Tooltip>

				{/* Download */}
				<Tooltip>
					<TooltipTrigger asChild>
						<Button
							variant="ghost"
							size="icon"
							className="h-7 w-7"
							onClick={handleDownload}
							aria-label={isChat ? t("downloadCsv", "Download CSV") : undefined}
						>
							<DownloadIcon className="h-3.5 w-3.5" />
						</Button>
					</TooltipTrigger>
					<TooltipContent side="top">
						{t("downloadCsv", "Download CSV")}
					</TooltipContent>
				</Tooltip>
			</div>

			{/* Table container with scroll and max height */}
			<div
				ref={scrollRef}
				data-slot={isChat ? "table-scroll" : undefined}
				role={isChat ? "region" : undefined}
				tabIndex={isChat ? 0 : undefined}
				aria-label={isChat ? t("tableData", "Table data") : undefined}
				className={cn(
					isChat
						? "max-w-full overflow-x-auto"
						: "overflow-auto border border-border rounded-md",
					!isChat && (isExpanded ? "max-h-[70vh]" : "max-h-[400px]"),
				)}
			>
				<DndContext
					sensors={sensors}
					collisionDetection={closestCenter}
					onDragEnd={handleHeaderDragEnd}
				>
					<table
						className={cn(
							"w-full text-sm border-collapse",
							isChat && "m-0 table-auto",
						)}
					>
						{/* Sticky header */}
						{hasHeader && (
							<thead
								className={
									isChat
										? "border-b border-border/60 bg-transparent"
										: "sticky top-0 z-10 bg-muted/80 backdrop-blur-sm border-b border-border"
								}
							>
								<SortableContext
									items={visibleColumnIds}
									strategy={horizontalListSortingStrategy}
								>
									<tr>
										{visibleColumns.map((colIdx) => (
											<SortableHeaderCell
												key={colIdx}
												colIdx={colIdx}
												header={headers[colIdx]}
												sortColumn={sortColumn}
												sortDirection={sortDirection}
												onSort={handleColumnSort}
												appearance={appearance}
												cell={richCells?.[0]?.[colIdx]}
												align={
													isChat
														? (richCells?.[0]?.[colIdx]?.align ??
															(numericColumns[colIdx] ? "right" : "left"))
														: undefined
												}
											/>
										))}
									</tr>
								</SortableContext>
							</thead>
						)}
						<tbody>
							{sortedRows.length === 0 ? (
								<tr>
									<td
										colSpan={visibleColumns.length || 1}
										className="text-center py-8 text-muted-foreground text-sm"
									>
										{hasActiveFilters
											? t("noMatchingRows", "No matching rows")
											: t("noData", "No data")}
									</td>
								</tr>
							) : (
								displayedRows.map((row, rowIdx) => (
									<tr
										key={sourceRowIndexes.get(row)}
										className={cn(
											"border-b border-border/50 last:border-0",
											!isChat && rowIdx % 2 === 1 && "bg-muted/30",
										)}
									>
										{visibleColumns.map((colIdx) => {
											const cell = row[colIdx] || "";
											const richCell =
												richCells?.[sourceRowIndexes.get(row) ?? 0]?.[colIdx];
											if (isChat) {
												const alignment =
													richCell?.align ??
													richCells?.[0]?.[colIdx]?.align ??
													(numericColumns[colIdx] ? "right" : "left");
												return (
													<td
														key={colIdx}
														data-slot="table-cell"
														data-numeric={numericColumns[colIdx] || undefined}
														className={cn(
															"min-w-0 px-3 py-2.5 align-top",
															wrapCells && "max-w-[32rem]",
														)}
														style={{ textAlign: alignment }}
													>
														<div
															data-slot="table-cell-content"
															className={cn(
																"leading-relaxed",
																wrapCells
																	? "whitespace-normal break-words"
																	: "whitespace-nowrap [&>*]:whitespace-nowrap",
															)}
														>
															{richCell?.content ?? cell}
														</div>
													</td>
												);
											}
											const hasMarkdownContent =
												cell.includes("![") || cell.includes("](");
											const isLongText =
												cell.length > 100 && !hasMarkdownContent;
											const cellKey = `${colIdx}\u0000${cell}`;
											// Cells that already show everything need no toggle
											const isToggleable =
												!hasMarkdownContent && !isLongText && !wrapCells;
											const showsFullText =
												!isToggleable || expandedCells.has(cellKey);
											return (
												<td
													key={colIdx}
													className={cn(
														"px-2 py-1.5 align-top",
														showsFullText && !hasMarkdownContent
															? "min-w-[200px] max-w-[400px]"
															: "max-w-[300px]",
													)}
												>
													{hasMarkdownContent ? (
														<div className="flex flex-wrap items-center gap-1">
															<CellContent content={cell} />
														</div>
													) : isToggleable ? (
														// Every data cell is a toggle, so keep them out of
														// the tab sequence; the Wrap control expands all
														// cells for keyboard users.
														<button
															type="button"
															tabIndex={-1}
															aria-expanded={showsFullText}
															onClick={() => toggleCellExpanded(cellKey)}
															title={
																showsFullText
																	? t("clickToCollapse", "Click to collapse")
																	: t(
																			"cellClickToExpand",
																			"{{cell}}\n\nClick to expand",
																			{ cell },
																		)
															}
															className={cn(
																"block w-full cursor-pointer text-left",
																showsFullText
																	? "whitespace-pre-wrap wrap-break-word text-sm leading-relaxed"
																	: "truncate",
															)}
														>
															{cell}
														</button>
													) : (
														<div className="whitespace-pre-wrap wrap-break-word text-sm leading-relaxed">
															{cell}
														</div>
													)}
												</td>
											);
										})}
									</tr>
								))
							)}
						</tbody>
					</table>
				</DndContext>
			</div>

			{/* Expand/collapse for large tables */}
			{(isChat ? sortedRows.length : rows.length) > 10 && (
				<button
					type="button"
					aria-expanded={isChat ? isExpanded : undefined}
					onClick={() => setIsExpanded(!isExpanded)}
					className="w-full mt-1 py-1 text-xs text-muted-foreground hover:text-foreground transition-colors"
				>
					{isExpanded
						? "Show less"
						: t("showMoreLengthRows", "Show more ({{length}} rows)", {
								length: isChat ? sortedRows.length : rows.length,
							})}
				</button>
			)}

			{/* Hidden children for Slate to track elements. Inline style, not a
			    utility class: descendant rules like `[&_table]:block` outrank
			    `.hidden` and would render this tracking table as a duplicate. */}
			{!richCells && (
				<table style={{ display: "none" }} aria-hidden="true">
					<tbody>{children}</tbody>
				</table>
			)}
		</div>
	);
}

// Re-export utilities for use in table components
export { tableToCSV, tableToMarkdown, downloadCSV };
