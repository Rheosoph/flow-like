"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowRight } from "lucide-react";
import { type ReactNode, useEffect, useRef } from "react";
import { useAppPermissions } from "../../hooks/use-app-permissions";
import { categoryColor } from "../../lib/category-meta";
import { RolePermissions } from "../../lib/permission/role-permission";
import type { LibraryCell, LibrarySection, SuiteGroup } from "./library-layout";
import { type QuickTarget, suiteSettingsHref } from "./library-quick-settings";
import { SuiteCard, SuiteDrawer, SuiteSheet } from "./library-suite";
import type { LibraryItem } from "./library-types";

export type RenderMember = (
	suite: SuiteGroup,
	variant: "grid" | "row",
) => (item: LibraryItem, primary: boolean) => ReactNode;

export interface GridCellProps {
	cell: LibraryCell;
	compact: boolean;
	gridWidth: number;
	openSuiteId: string | null;
	sectionLabel: (section: LibrarySection) => string;
	onFilter: (id: string) => void;
	onToggleSuite: (id: string) => void;
	onCloseSuite: () => void;
	onQuick: (target: QuickTarget) => void;
	renderApp: (item: LibraryItem) => ReactNode;
	renderMember: RenderMember;
}

export function GridCell({
	cell,
	compact,
	gridWidth,
	openSuiteId,
	sectionLabel,
	onFilter,
	onToggleSuite,
	onCloseSuite,
	onQuick,
	renderApp,
	renderMember,
}: Readonly<GridCellProps>) {
	switch (cell.kind) {
		case "label":
			return (
				<GroupLabel
					section={cell.section}
					label={sectionLabel(cell.section)}
					compact={compact}
					onOnly={() => onFilter(cell.section.id)}
				/>
			);
		case "app":
			return <div className="min-w-0">{renderApp(cell.item)}</div>;
		case "suite":
			return (
				<SuiteCard
					suite={cell.suite}
					open={openSuiteId === cell.suite.group.id}
					compact={compact}
					onToggle={() => onToggleSuite(cell.suite.group.id)}
					onQuick={() => onQuick({ kind: "suite", suite: cell.suite })}
				/>
			);
		case "drawer":
			return (
				<OpenSuiteDrawer
					suite={cell.suite}
					column={cell.column}
					columns={cell.columns}
					gridWidth={gridWidth}
					onClose={onCloseSuite}
					renderMember={renderMember(cell.suite, "grid")}
				/>
			);
	}
}

function sectionColor(section: LibrarySection): string {
	if (section.kind === "pinned") return "var(--foreground)";
	if (section.kind === "suites") return "var(--primary)";
	return categoryColor(section.category);
}

/** A group label that takes one grid cell, so a small group never leaves a row empty. */
function GroupLabel({
	section,
	label,
	compact,
	onOnly,
}: Readonly<{
	section: LibrarySection;
	label: string;
	compact: boolean;
	onOnly: () => void;
}>) {
	const { t } = useTranslation("common");
	const color = sectionColor(section);
	const count =
		section.kind === "suites"
			? t("librarySuiteCount", "{{count}} suites", {
					count: section.suites.length,
				})
			: t("libraryAppCount", "{{count}} apps", { count: section.apps.length });
	const dot = (
		<span
			className="block h-2.5 w-2.5 shrink-0 rounded-full"
			style={{
				background: color,
				boxShadow: `0 0 0 4px color-mix(in oklch, ${color} 16%, transparent)`,
			}}
		/>
	);

	if (compact) {
		return (
			<div className="col-span-full mt-3 flex items-center gap-3 first:mt-0">
				{dot}
				<h3 className="text-base font-bold tracking-[-0.01em]">{label}</h3>
				<span className="text-xs text-muted-foreground">{count}</span>
			</div>
		);
	}

	return (
		<div
			className="flex min-h-[266px] flex-col justify-between rounded-[20px] border p-[22px]"
			style={{
				background: `color-mix(in oklch, ${color} 8%, transparent)`,
				borderColor: `color-mix(in oklch, ${color} 13%, transparent)`,
			}}
		>
			<div>
				{dot}
				<h3 className="mb-1 mt-[18px] text-2xl font-bold tracking-[-0.02em]">
					{label}
				</h3>
				<div className="text-[13px] text-muted-foreground">{count}</div>
			</div>
			<button
				type="button"
				onClick={onOnly}
				className="flex items-center gap-1.5 self-start rounded-sm text-[13px] font-semibold text-foreground focus-visible:outline-2 focus-visible:outline-offset-[3px] focus-visible:outline-primary"
			>
				{t("libraryShowOnly", "Show only these")}
				<ArrowRight className="h-3.5 w-3.5" />
			</button>
		</div>
	);
}

/** Adding apps to a suite is curation, which needs Admin on its anchor app. */
function useCanManageSuite(suite: SuiteGroup | null): boolean {
	const permissions = useAppPermissions(suite?.group.owner_app_id);
	return (
		!!suite && !permissions.isLoading && permissions.can(RolePermissions.Admin)
	);
}

function OpenSuiteDrawer({
	suite,
	column,
	columns,
	gridWidth,
	onClose,
	renderMember,
}: Readonly<{
	suite: SuiteGroup;
	column: number;
	columns: number;
	gridWidth: number;
	onClose: () => void;
	renderMember: (item: LibraryItem, primary: boolean) => ReactNode;
}>) {
	const canManage = useCanManageSuite(suite);
	const ref = useRef<HTMLDivElement>(null);
	useEffect(() => {
		ref.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
	}, []);
	return (
		<div ref={ref} className="col-span-full">
			<SuiteDrawer
				suite={suite}
				column={column}
				columns={columns}
				gridWidth={gridWidth}
				settingsHref={suiteSettingsHref(suite)}
				canManage={canManage}
				onClose={onClose}
				renderMember={renderMember}
			/>
		</div>
	);
}

export function MobileSuiteSheet({
	suite,
	onClose,
	renderMember,
}: Readonly<{
	suite: SuiteGroup | null;
	onClose: () => void;
	renderMember: RenderMember;
}>) {
	const canManage = useCanManageSuite(suite);
	return (
		<SuiteSheet
			suite={suite}
			open={suite !== null}
			onOpenChange={(open) => {
				if (!open) onClose();
			}}
			settingsHref={suite ? suiteSettingsHref(suite) : ""}
			canManage={canManage}
			renderMember={suite ? renderMember(suite, "row") : () => null}
		/>
	);
}
