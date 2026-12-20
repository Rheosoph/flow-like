"use client";

import { useTranslation } from "@flow-like/locales";
import {
	AlertTriangle,
	ArrowLeft,
	Database,
	MoreHorizontal,
	RefreshCw,
} from "lucide-react";
import type React from "react";
import { useCallback, useMemo, useState } from "react";
import { toast } from "sonner";
import { useAppPermissions } from "../../../hooks/use-app-permissions";
import { useInvalidateInvoke, useInvoke } from "../../../hooks/use-invoke";
import { cn } from "../../../lib";
import type { IColumnMetadata } from "../../../lib/column-metadata";
import { getErrorMessage } from "../../../lib/error-message";
import { RolePermissions } from "../../../lib/permission/role-permission";
import { asArray } from "../../../lib/response-shape";
import { useBackend } from "../../../state/backend-state";
import {
	type IAddColumnPayload,
	type IDatabaseSelector,
	parseIndexType,
} from "../../../state/backend-state/db-state";
import type { IBackendRole } from "../../../state/backend-state/types";
import { Button } from "../../ui/button";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "../../ui/dropdown-menu";
import LanceDBExplorer, {
	LanceTableHeading,
	arrowToLanceSchema,
} from "../../ui/lance-viewer";
import {
	DatabaseDeleteDialog,
	DatabaseDeleteMenuItems,
	type DatabaseDeleteOperation,
	databaseDeleteOperations,
} from "../data-studio/database-delete-controls";
import { DatabaseHistoryControls } from "../data-studio/database-history-controls";
import {
	databaseSelectorKey,
	isDatabaseSnapshot,
} from "../data-studio/database-reference";
import { OfflineManagedBadge } from "../offline-access/offline-managed-badge";
import { SectionLockedPanel } from "../permission/permission-gate";
import { PermissionNotice } from "../permission/permission-notice";
import {
	type TableLayout,
	TableLayoutSwitch,
	TableRecordSheet,
	TableRowCards,
	useCompactWidth,
} from "./table-row-cards";

const READ_DATA = [RolePermissions.ReadFiles, RolePermissions.ReadDatabase];
const WRITE_DATA = [RolePermissions.WriteFiles, RolePermissions.WriteDatabase];

export const DEFAULT_TABLE_PAGE_SIZE = 25;

export interface TableInspectorProps {
	appId: string;
	table: string;
	userScoped?: boolean;
	selector?: IDatabaseSelector;
	onSelectorChange?: (selector: IDatabaseSelector) => void;
	onTableDeleted?: () => void;
	/** Controlled page (1-based). Falls back to internal state when omitted. */
	page?: number;
	pageSize?: number;
	onPageChange?: (page: number, pageSize: number) => void;
	className?: string;
	/** Hosted inside another chrome: drop the fullscreen escape hatch. */
	embedded?: boolean;
	/** Shows a back button before the table name. */
	onBack?: () => void;
}

interface TableInspectorDataProps extends TableInspectorProps {
	leading?: React.ReactNode;
	meta?: React.ReactNode;
	/** The inspector is narrower than a grid can use: rows read as cards unless the grid is picked. */
	narrow?: boolean;
}

export function TableInspector(props: Readonly<TableInspectorProps>) {
	return (
		<TableInspectorView
			key={`${props.appId}:${props.table}:${props.userScoped ?? false}`}
			{...props}
		/>
	);
}

function TableInspectorView(props: Readonly<TableInspectorProps>) {
	const permissions = useAppPermissions(props.appId);
	const backend = useBackend();
	const [internalSelector, setInternalSelector] = useState<IDatabaseSelector>(
		{},
	);
	const selector = props.selector ?? internalSelector;
	const [measureRef, narrow] = useCompactWidth();
	const referenceHistory = useInvoke(
		backend.dbState.databaseHistory,
		backend.dbState,
		[props.appId, props.table, props.userScoped, selector],
		Boolean(props.appId && props.table) && permissions.can(...READ_DATA),
	);
	// Resolve a movable tag once so rows, schema and count use the same version.
	const resolvedSelector =
		selector.tag && referenceHistory.data?.reference
			? {
					branch: referenceHistory.data.reference.branch,
					version: referenceHistory.data.reference.version,
					read_only: selector.read_only,
				}
			: selector;
	const select = (next: IDatabaseSelector) => {
		setInternalSelector(next);
		props.onSelectorChange?.(next);
		if (!props.onSelectorChange)
			props.onPageChange?.(1, props.pageSize ?? DEFAULT_TABLE_PAGE_SIZE);
	};
	const canRead = permissions.can(...READ_DATA);
	const leading = props.onBack ? (
		<TableInspectorBackButton onClick={props.onBack} />
	) : null;
	const offlineWrites = backend.offlineWritesState;
	const meta =
		props.appId && props.table && canRead ? (
			<>
				<DatabaseHistoryControls
					key={databaseSelectorKey(selector)}
					appId={props.appId}
					table={props.table}
					userScoped={props.userScoped}
					selector={selector}
					canWrite={permissions.can(...WRITE_DATA)}
					onSelect={select}
				/>
				{offlineWrites && (
					<OfflineManagedBadge
						appId={props.appId}
						table={props.table}
						userScoped={props.userScoped}
						state={offlineWrites}
					/>
				)}
			</>
		) : null;
	const unresolved =
		canRead &&
		(referenceHistory.error ||
			(selector.tag && !referenceHistory.data?.reference));
	return (
		<div
			ref={measureRef}
			className={cn("flex h-full min-h-0 min-w-0 flex-col", props.className)}
		>
			{unresolved ? (
				<div className="flex flex-col gap-3">
					<TableInspectorHeader
						leading={leading}
						tableName={props.table}
						meta={meta}
					/>
					<div className="space-y-2 text-sm">
						<p role={referenceHistory.error ? "alert" : "status"}>
							{referenceHistory.error
								? getErrorMessage(referenceHistory.error)
								: "Resolving tagged snapshot…"}
						</p>
						{referenceHistory.error && (
							<Button
								variant="outline"
								onClick={() => void referenceHistory.refetch()}
							>
								Retry
							</Button>
						)}
					</div>
				</div>
			) : (
				<TableInspectorData
					key={databaseSelectorKey(resolvedSelector)}
					{...props}
					className="min-h-0"
					selector={resolvedSelector}
					leading={leading}
					meta={meta}
					narrow={narrow}
				/>
			)}
		</div>
	);
}

function TableInspectorData({
	appId,
	table,
	userScoped,
	selector,
	onTableDeleted,
	page,
	pageSize,
	onPageChange,
	className,
	embedded,
	leading,
	meta,
	narrow = false,
}: Readonly<TableInspectorDataProps>) {
	const { t } = useTranslation("settings");
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	const permissions = useAppPermissions(appId);
	const canRead = permissions.can(...READ_DATA);
	const canWrite =
		permissions.can(...WRITE_DATA) && !isDatabaseSnapshot(selector);
	// `can` degrades open for a local app's or an unknown role; the API still enforces Admin.
	const canManageColumnAccess = permissions.can(RolePermissions.Admin);
	const knownAttributes = useRoleAttributes(
		appId,
		Boolean(appId) && canWrite && canManageColumnAccess,
	);

	const [deleteOperation, setDeleteOperation] =
		useState<DatabaseDeleteOperation | null>(null);
	const [pickedLayout, setPickedLayout] = useState<TableLayout | null>(null);
	const [openRow, setOpenRow] = useState<Record<string, unknown> | null>(null);
	const [internalPage, setInternalPage] = useState(page ?? 1);
	const [internalPageSize, setInternalPageSize] = useState(
		pageSize ?? DEFAULT_TABLE_PAGE_SIZE,
	);

	const scopeKey = `${appId}:${table}:${userScoped ? "user" : "app"}`;
	const [lastScopeKey, setLastScopeKey] = useState(scopeKey);
	if (lastScopeKey !== scopeKey) {
		// A host that swaps tables under one instance would otherwise carry the
		// previous table's page number into an offset the new table may not have.
		setLastScopeKey(scopeKey);
		setInternalPage(page ?? 1);
	}

	const activePage = Math.max(1, page ?? internalPage);
	const activePageSize = pageSize ?? internalPageSize;
	const offset = (activePage - 1) * activePageSize;

	// Backends without a database (the website's empty state) throw on every
	// call, so nothing may be requested before a table is actually selected.
	const hasTarget = Boolean(appId) && Boolean(table);
	const enabled = hasTarget && canRead;

	const schema = useInvoke(
		backend.dbState.getSchema,
		backend.dbState,
		[appId, table, userScoped, selector],
		enabled,
	);
	const count = useInvoke(
		backend.dbState.countItems,
		backend.dbState,
		[appId, table, userScoped, selector],
		enabled,
	);
	const list = useInvoke(
		backend.dbState.listItems,
		backend.dbState,
		[appId, table, offset, activePageSize, userScoped, selector],
		enabled,
	);

	const lanceSchema = useMemo(
		() => (schema.data ? arrowToLanceSchema(schema.data) : null),
		[schema.data],
	);

	const handlePageRequest = useCallback(
		(args: { page: number; pageSize: number }) => {
			setInternalPage(args.page);
			setInternalPageSize(args.pageSize);
			onPageChange?.(args.page, args.pageSize);
		},
		[onPageChange],
	);

	const handleRefresh = useCallback(() => {
		schema.refetch();
		count.refetch();
		list.refetch();
		void invalidate(backend.dbState.databaseHistory, [appId, table]);
	}, [
		schema.refetch,
		count.refetch,
		list.refetch,
		invalidate,
		backend.dbState,
		appId,
		table,
	]);

	const handleOptimize = useCallback(
		async (keepVersions = true, olderThanDays?: number) => {
			try {
				const cleanup = await backend.dbState.optimize(
					appId,
					table,
					keepVersions,
					userScoped,
					selector,
					olderThanDays,
				);
				toast.success(
					cleanup
						? t(
								"optimizedTablePruned",
								"Optimized table. Old versions removed: {{versions}}",
								{ versions: cleanup.old_versions },
							)
						: t("optimizedTable", "Optimized table"),
				);
				handleRefresh();
			} catch (err) {
				toast.error(
					t("optimizeFailedMessage", "Optimize failed: {{message}}", {
						message: getErrorMessage(err),
					}),
				);
				throw err;
			}
		},
		[backend.dbState, appId, table, userScoped, selector, handleRefresh, t],
	);

	const handleUpdateItem = useCallback(
		async (filter: string, updates: Record<string, unknown>) => {
			try {
				await backend.dbState.updateItem(
					appId,
					table,
					filter,
					updates,
					userScoped,
					selector,
				);
				handleRefresh();
			} catch (err) {
				toast.error(
					t("updateFailedMessage", "Update failed: {{message}}", {
						message: getErrorMessage(err),
					}),
				);
				throw err;
			}
		},
		[backend.dbState, appId, table, userScoped, selector, handleRefresh, t],
	);

	const handleDropColumns = useCallback(
		async (columns: string[]) => {
			try {
				await backend.dbState.dropColumns(
					appId,
					table,
					columns,
					userScoped,
					selector,
				);
				toast.success(
					t("droppedColumns", {
						defaultValue_one: "Dropped column",
						defaultValue_other: "Dropped columns",
						count: columns.length,
					}),
				);
				handleRefresh();
			} catch (err) {
				toast.error(
					t("dropColumnFailedMessage", "Drop column failed: {{message}}", {
						message: getErrorMessage(err),
					}),
				);
				throw err;
			}
		},
		[backend.dbState, appId, table, userScoped, selector, handleRefresh, t],
	);

	const handleAddColumn = useCallback(
		async (column: IAddColumnPayload) => {
			try {
				await backend.dbState.addColumn(
					appId,
					table,
					column,
					userScoped,
					selector,
				);
				toast.success(
					t("addedColumnName", 'Added column "{{name}}"', {
						name: column.name,
					}),
				);
				handleRefresh();
			} catch (err) {
				toast.error(
					t("addColumnFailedMessage", "Add column failed: {{message}}", {
						message: getErrorMessage(err),
					}),
				);
				throw err;
			}
		},
		[backend.dbState, appId, table, userScoped, selector, handleRefresh, t],
	);

	const handleAlterColumn = useCallback(
		async (column: string, nullable: boolean) => {
			try {
				await backend.dbState.alterColumn(
					appId,
					table,
					column,
					nullable,
					userScoped,
					selector,
				);
				toast.success(
					t("alteredColumnName", 'Altered column "{{name}}"', { name: column }),
				);
				handleRefresh();
			} catch (err) {
				toast.error(
					t("alterColumnFailedMessage", "Alter column failed: {{message}}", {
						message: getErrorMessage(err),
					}),
				);
				throw err;
			}
		},
		[backend.dbState, appId, table, userScoped, selector, handleRefresh, t],
	);

	const handleSetPrimaryKey = useCallback(
		async (column: string) => {
			try {
				await backend.dbState.setPrimaryKey(
					appId,
					table,
					column,
					userScoped,
					selector,
				);
				toast.success(
					t("tableKeySetMessage", '"{{name}}" is now the table key', {
						name: column,
					}),
				);
				handleRefresh();
			} catch (err) {
				toast.error(
					t("tableKeySetFailedMessage", "Set table key failed: {{message}}", {
						message: getErrorMessage(err),
					}),
				);
				throw err;
			}
		},
		[backend.dbState, appId, table, userScoped, selector, handleRefresh, t],
	);

	const handleSetColumnMetadata = useCallback(
		async (column: string, metadata: IColumnMetadata) => {
			try {
				const saved = await backend.dbState.setColumnMetadata(
					appId,
					table,
					column,
					metadata,
					userScoped,
					selector,
				);
				toast.success(
					t("columnMetadataSavedMessage", 'Saved the details of "{{name}}"', {
						name: column,
					}),
				);
				handleRefresh();
				return saved;
			} catch (err) {
				toast.error(
					t(
						"columnMetadataFailedMessage",
						"Saving column details failed: {{message}}",
						{ message: getErrorMessage(err) },
					),
				);
				throw err;
			}
		},
		[backend.dbState, appId, table, userScoped, selector, handleRefresh, t],
	);

	const handleGetIndices = useCallback(
		async () => backend.dbState.getIndices(appId, table, userScoped, selector),
		[backend.dbState, appId, table, userScoped, selector],
	);

	const handleDropIndex = useCallback(
		async (indexName: string) => {
			try {
				await backend.dbState.dropIndex(
					appId,
					table,
					indexName,
					userScoped,
					selector,
				);
				toast.success(
					t("droppedIndexName", 'Dropped index "{{name}}"', {
						name: indexName,
					}),
				);
				handleRefresh();
			} catch (err) {
				toast.error(
					t("dropIndexFailedMessage", "Drop index failed: {{message}}", {
						message: getErrorMessage(err),
					}),
				);
				throw err;
			}
		},
		[backend.dbState, appId, table, userScoped, selector, handleRefresh, t],
	);

	const handleBuildIndex = useCallback(
		async (column: string, indexType: string) => {
			try {
				await backend.dbState.buildIndex(
					appId,
					table,
					column,
					parseIndexType(indexType),
					undefined,
					userScoped,
					selector,
				);
				toast.success(
					t("builtIndexOnColumn", 'Built index on "{{column}}"', { column }),
				);
				handleRefresh();
			} catch (err) {
				toast.error(
					t("buildIndexFailedMessage", "Build index failed: {{message}}", {
						message: getErrorMessage(err),
					}),
				);
				throw err;
			}
		},
		[backend.dbState, appId, table, userScoped, selector, handleRefresh, t],
	);

	// Column layouts are stored per table; without the app they collide across
	// every project that happens to use the same table name.
	const settingsScope = userScoped ? `${appId}:user` : appId;

	const containerCls = cn(
		"flex flex-col h-full grow max-h-full min-w-0",
		className,
	);
	const header = (
		<TableInspectorHeader leading={leading} tableName={table} meta={meta} />
	);

	if (!hasTarget) {
		return (
			<TableInspectorNotice
				className={containerCls}
				header={<TableInspectorHeader leading={leading} />}
				title={t("selectATable", "Select a table")}
				description={t(
					"chooseATableToInspectItsRowsSchemaAndIndexes",
					"Choose a table to inspect its rows, schema, and indexes.",
				)}
			/>
		);
	}

	if (permissions.isLoading) {
		return <TableInspectorSkeleton className={containerCls} header={header} />;
	}

	// An empty grid reads as "this table has no rows", which is the opposite of
	// "you may not read it" — so a denial replaces the grid instead of filling it.
	if (!canRead) {
		return (
			<div className={cn(containerCls, "gap-3")}>
				<TableInspectorHeader leading={leading} tableName={table} />
				<SectionLockedPanel
					feature={t("tableData", "Table data")}
					description={t(
						"yourRoleCannotReadThisProjectsTables",
						"Your role cannot read this project's tables, so this table's rows, schema and indexes stay hidden.",
					)}
					missing={READ_DATA}
					roleName={permissions.roleName}
				/>
			</div>
		);
	}

	const loadError = schema.error ?? list.error ?? count.error;
	if (loadError) {
		return (
			<TableInspectorNotice
				className={containerCls}
				destructive
				title={t("couldNotOpenTableName", 'Could not open "{{name}}"', {
					name: table,
				})}
				description={getErrorMessage(
					loadError,
					t("common:unknownError", "Unknown error"),
				)}
				header={header}
				onRetry={handleRefresh}
			/>
		);
	}

	if (!schema.data || !list.data) {
		return <TableInspectorSkeleton className={containerCls} header={header} />;
	}

	const deleteOperations = permissions.can(...WRITE_DATA)
		? databaseDeleteOperations(selector ?? {}, Boolean(onTableDeleted))
		: [];
	const readOnlyNotice = !permissions.can(...WRITE_DATA) && (
		<PermissionNotice
			tone="readOnly"
			className="mb-3 shrink-0"
			title={t("tableIsReadOnly", "This table is read-only for you")}
			description={t(
				"editingRowsColumnsAndIndexesNeedsWriteAccess",
				"Editing rows, adding or altering columns, building indexes and optimizing are hidden because your role cannot write this project's data.",
			)}
			missing={WRITE_DATA}
		/>
	);
	const deleteDialog = deleteOperations.length > 0 && (
		<DatabaseDeleteDialog
			operation={deleteOperation}
			onOperationChange={setDeleteOperation}
			appId={appId}
			table={table}
			userScoped={userScoped}
			selector={selector ?? {}}
			onChanged={handleRefresh}
			onTableDeleted={onTableDeleted}
		/>
	);
	const layout: TableLayout = narrow ? (pickedLayout ?? "cards") : "grid";
	const layoutSwitch = narrow && (
		<TableLayoutSwitch value={layout} onChange={setPickedLayout} />
	);

	if (layout === "cards" && lanceSchema) {
		const rows = asArray(list.data) as Record<string, unknown>[];
		return (
			<div className={cn(containerCls, "gap-3")}>
				{readOnlyNotice}
				<TableInspectorCompactHeader
					leading={leading}
					tableName={table}
					rowCount={count.data}
					columnCount={lanceSchema.fields.length}
					meta={meta}
					actions={
						<>
							{layoutSwitch}
							<TableCompactMenu
								refreshing={
									schema.isFetching || count.isFetching || list.isFetching
								}
								onRefresh={handleRefresh}
							>
								{deleteOperations.length > 0 && (
									<>
										<DropdownMenuSeparator />
										<DatabaseDeleteMenuItems
											operations={deleteOperations}
											onSelect={setDeleteOperation}
										/>
									</>
								)}
							</TableCompactMenu>
						</>
					}
				/>
				<TableRowCards
					fields={lanceSchema.fields}
					primaryKey={lanceSchema.primaryKey}
					rows={rows}
					total={count.data}
					page={activePage}
					pageSize={activePageSize}
					loading={list.isFetching}
					onPageChange={(next) =>
						handlePageRequest({ page: next, pageSize: activePageSize })
					}
					onOpenRow={setOpenRow}
				/>
				<TableRecordSheet
					row={openRow}
					fields={lanceSchema.fields}
					primaryKey={lanceSchema.primaryKey}
					tableName={table}
					onOpenChange={(open) => {
						if (!open) setOpenRow(null);
					}}
					onOpenGrid={() => {
						setOpenRow(null);
						setPickedLayout("grid");
					}}
				/>
				{deleteDialog}
			</div>
		);
	}

	return (
		<div className={containerCls}>
			{readOnlyNotice}
			<LanceDBExplorer
				appId={appId}
				total={count.data}
				tableName={table}
				settingsScope={settingsScope}
				allowFullscreen={!embedded}
				arrowSchema={schema.data}
				rows={asArray(list.data)}
				initialPage={activePage}
				initialPageSize={activePageSize}
				onPageRequest={handlePageRequest}
				loading={list.isLoading}
				error={list.error?.message}
				onRefresh={handleRefresh}
				refreshing={schema.isFetching || count.isFetching || list.isFetching}
				leading={leading}
				meta={meta}
				menuItems={
					deleteOperations.length > 0 ? (
						<DatabaseDeleteMenuItems
							operations={deleteOperations}
							onSelect={setDeleteOperation}
						/>
					) : undefined
				}
				onOptimize={canWrite ? handleOptimize : undefined}
				onUpdateItem={canWrite ? handleUpdateItem : undefined}
				onDropColumns={canWrite ? handleDropColumns : undefined}
				onAddColumn={canWrite ? handleAddColumn : undefined}
				onAlterColumn={canWrite ? handleAlterColumn : undefined}
				onSetPrimaryKey={canWrite ? handleSetPrimaryKey : undefined}
				onSetColumnMetadata={canWrite ? handleSetColumnMetadata : undefined}
				canManageColumnAccess={canManageColumnAccess}
				knownAttributes={knownAttributes}
				onGetIndices={handleGetIndices}
				onDropIndex={canWrite ? handleDropIndex : undefined}
				onBuildIndex={canWrite ? handleBuildIndex : undefined}
			>
				{layoutSwitch}
				{deleteDialog}
			</LanceDBExplorer>
		</div>
	);
}

const roleAttributes = (role: IBackendRole) => role.attributes ?? [];

/** The attributes the app's roles hold, sorted; undefined while the roles are unknown. */
function useRoleAttributes(appId: string, enabled: boolean) {
	const backend = useBackend();
	const roles = useInvoke(
		backend.roleState.getRoles,
		backend.roleState,
		[appId],
		enabled,
	);
	return useMemo(() => {
		if (!roles.data) return undefined;
		const attributes = asArray(roles.data[1]).flatMap(roleAttributes);
		return [...new Set(attributes)].toSorted();
	}, [roles.data]);
}

const LOADING_COLUMN_KEYS = ["one", "two", "three", "four", "five"];
const LOADING_ROW_KEYS = [
	"one",
	"two",
	"three",
	"four",
	"five",
	"six",
	"seven",
	"eight",
];

function TableInspectorBackButton({ onClick }: { onClick: () => void }) {
	const { t } = useTranslation("settings");
	return (
		<Button
			variant="ghost"
			size="icon"
			className="size-8 shrink-0"
			aria-label={t("back", "Back")}
			title={t("back", "Back")}
			onClick={onClick}
		>
			<ArrowLeft />
		</Button>
	);
}

const TableInspectorHeader: React.FC<{
	leading?: React.ReactNode;
	tableName?: string;
	meta?: React.ReactNode;
}> = ({ leading, tableName, meta }) => (
	<div className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2">
		<div className="flex min-w-0 items-center gap-1.5">
			{leading}
			{tableName && <LanceTableHeading name={tableName} />}
		</div>
		{meta && (
			<div className="flex min-w-0 items-center gap-3">
				<span aria-hidden className="h-5 w-px shrink-0 bg-border" />
				{meta}
			</div>
		)}
	</div>
);

const TableInspectorCompactHeader: React.FC<{
	leading?: React.ReactNode;
	tableName: string;
	rowCount?: number;
	columnCount?: number;
	meta?: React.ReactNode;
	actions?: React.ReactNode;
}> = ({ leading, tableName, rowCount, columnCount, meta, actions }) => (
	<div className="flex shrink-0 flex-col gap-2">
		<div className="flex min-w-0 items-center gap-1.5">
			{leading}
			<div className="min-w-0 flex-1">
				<LanceTableHeading
					name={tableName}
					rowCount={rowCount}
					columnCount={columnCount}
				/>
			</div>
			{actions}
		</div>
		{meta && (
			<div className="flex min-w-0 flex-wrap items-center gap-2">{meta}</div>
		)}
	</div>
);

/** The card view's own ⋯: refresh, then the host's table operations. Schema, indexes and optimize live in the grid. */
function TableCompactMenu({
	refreshing,
	onRefresh,
	children,
}: Readonly<{
	refreshing: boolean;
	onRefresh: () => void;
	children?: React.ReactNode;
}>) {
	const { t } = useTranslation("settings");
	return (
		<DropdownMenu modal={false}>
			<DropdownMenuTrigger asChild>
				<Button
					type="button"
					variant="ghost"
					size="icon"
					className="size-8 shrink-0"
					aria-label={t("tableActions", "Table actions")}
					title={t("tableActions", "Table actions")}
				>
					<MoreHorizontal className="size-4" aria-hidden />
				</Button>
			</DropdownMenuTrigger>
			<DropdownMenuContent align="end">
				<DropdownMenuItem onSelect={onRefresh} disabled={refreshing}>
					<RefreshCw className={cn(refreshing && "animate-spin")} />
					{t("refresh", "Refresh")}
				</DropdownMenuItem>
				{children}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

const TableInspectorSkeleton: React.FC<{
	header: React.ReactNode;
	className?: string;
}> = ({ header, className }) => (
	<div className={cn(className, "gap-3")}>
		{header}
		<div className="flex items-center gap-2">
			<div className="h-8 w-80 max-w-full bg-muted animate-pulse rounded-md" />
			<div className="ml-auto h-8 w-28 bg-muted animate-pulse rounded-md" />
		</div>
		<div className="flex-1 rounded-xl border overflow-hidden">
			<div className="h-10 bg-muted/60 border-b flex items-center gap-4 px-4">
				{LOADING_COLUMN_KEYS.map((key, index) => (
					<div
						key={key}
						className="h-4 bg-muted animate-pulse rounded"
						style={{ width: `${60 + index * 20}px` }}
					/>
				))}
			</div>
			{LOADING_ROW_KEYS.map((rowKey, rowIndex) => (
				<div
					key={rowKey}
					className="h-10 border-b flex items-center gap-4 px-4"
				>
					{LOADING_COLUMN_KEYS.map((columnKey, columnIndex) => (
						<div
							key={`${rowKey}-${columnKey}`}
							className="h-3.5 bg-muted/50 animate-pulse rounded"
							style={{ width: `${40 + ((rowIndex + columnIndex) % 4) * 25}px` }}
						/>
					))}
				</div>
			))}
		</div>
	</div>
);

const TableInspectorNotice: React.FC<{
	header: React.ReactNode;
	title: string;
	description: string;
	className?: string;
	destructive?: boolean;
	onRetry?: () => void;
}> = ({ header, title, description, className, destructive, onRetry }) => {
	const { t } = useTranslation("settings");
	return (
		<div className={cn(className, "gap-3")}>
			{header}
			<div className="flex flex-1 items-center justify-center">
				<div className="max-w-md rounded-lg border bg-card p-8 text-center">
					{destructive ? (
						<AlertTriangle className="mx-auto mb-4 h-10 w-10 text-destructive" />
					) : (
						<Database className="mx-auto mb-4 h-10 w-10 text-muted-foreground" />
					)}
					<h3 className="mb-2 text-lg font-semibold">{title}</h3>
					<p className="text-sm text-muted-foreground break-words">
						{description}
					</p>
					{onRetry && (
						<Button className="mt-5" variant="outline" onClick={onRetry}>
							<RefreshCw className="mr-2 h-4 w-4" />
							{t("retry", "Retry")}
						</Button>
					)}
				</div>
			</div>
		</div>
	);
};
