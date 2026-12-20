"use client";

import { useTranslation } from "@flow-like/locales";
import { Hammer, Package, Plus, Workflow } from "lucide-react";
import { usePathname, useSearchParams } from "next/navigation";
import { useState } from "react";
import { toast } from "sonner";
import { useDeveloperMode } from "../../hooks/use-developer-mode";
import { useInvoke } from "../../hooks/use-invoke";
import { appDenProps } from "../../lib/bot-den/app-targets";
import { useBackend } from "../../state/backend-state";
import { CreateFlowDialog } from "../create-flow-dialog";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuGroup,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import {
	SidebarGroup,
	SidebarMenu,
	SidebarMenuButton,
	SidebarMenuItem,
	useSidebar,
} from "../ui/sidebar";
import { ShellLink } from "./shell-link";
import { isWithinPath } from "./shell-nav";

const PACKAGES_ROUTE = "/store/packages?tab=mine";
const BUILD_PATHS: readonly string[] = [
	"/flow",
	"/developer",
	"/store/packages",
	"/store/package-workspace",
];
const ITEM = "min-h-9 gap-2.5 rounded-md px-2.5";

function flowHref(appId: string, boardId: string): string {
	return `/flow?${new URLSearchParams({ id: boardId, app: appId })}`;
}

/** The boards open in this session. */
function OpenFlowItems() {
	const { t } = useTranslation("common");
	const backend = useBackend();
	const pathname = usePathname();
	const params = useSearchParams();
	const openBoards = useInvoke(
		backend.boardState.getOpenBoards,
		backend.boardState,
		[],
	);
	const boards = openBoards.data ?? [];
	if (boards.length === 0) return null;
	return (
		<>
			<DropdownMenuSeparator />
			<DropdownMenuLabel className="px-2.5 text-xs font-normal text-muted-foreground">
				{t("openFlows", "Open Flows")}
			</DropdownMenuLabel>
			<DropdownMenuGroup className="max-h-64 overflow-y-auto">
				{boards.map(([appId, boardId, boardName]) => {
					const active = pathname === "/flow" && params.get("id") === boardId;
					return (
						<DropdownMenuItem
							key={boardId}
							asChild
							className={ITEM}
							{...appDenProps({
								kind: "board",
								appId,
								id: boardId,
								label: boardName,
							})}
						>
							<ShellLink
								href={flowHref(appId, boardId)}
								aria-current={active ? "page" : undefined}
							>
								<Workflow />
								<span className="min-w-0 flex-1 truncate">{boardName}</span>
							</ShellLink>
						</DropdownMenuItem>
					);
				})}
			</DropdownMenuGroup>
		</>
	);
}

/**
 * One Build row while Builder tools are on. Its menu creates a flow, opens the packages and
 * jumps to the boards open in this session.
 */
export function BuildNav({
	onCreateProject,
	signedIn,
}: Readonly<{
	onCreateProject?: (projectName: string, isOnline: boolean) => Promise<void>;
	signedIn: boolean;
}>) {
	const { t } = useTranslation(["nav", "common"]);
	const { developerMode } = useDeveloperMode();
	const { isMobile } = useSidebar();
	const pathname = usePathname() ?? "/";
	const [creating, setCreating] = useState(false);
	if (!developerMode) return null;
	const label = t("nav:shell.build", "Build");
	const active = BUILD_PATHS.some((path) => isWithinPath(pathname, path));
	return (
		<SidebarGroup className="py-1">
			<SidebarMenu className="gap-0.5">
				<SidebarMenuItem>
					<DropdownMenu>
						<DropdownMenuTrigger asChild>
							<SidebarMenuButton
								tooltip={label}
								isActive={active}
								className="data-[state=open]:bg-sidebar-accent"
							>
								<Hammer />
								<span>{label}</span>
							</SidebarMenuButton>
						</DropdownMenuTrigger>
						<DropdownMenuContent
							side={isMobile ? "bottom" : "right"}
							align="start"
							sideOffset={8}
							className="w-64 max-w-[calc(100vw-1rem)] rounded-xl p-1.5"
						>
							{onCreateProject && (
								<DropdownMenuItem
									className={ITEM}
									onSelect={() => setCreating(true)}
								>
									<Plus />
									{t("common:createFlow", "Create Flow")}
								</DropdownMenuItem>
							)}
							<DropdownMenuItem asChild className={ITEM}>
								<ShellLink href={PACKAGES_ROUTE}>
									<Package />
									{t("common:packages", "Packages")}
								</ShellLink>
							</DropdownMenuItem>
							<OpenFlowItems />
						</DropdownMenuContent>
					</DropdownMenu>
					{onCreateProject && (
						<CreateFlowDialog
							open={creating}
							onOpenChange={setCreating}
							onCreateProject={onCreateProject}
							isAuthenticated={signedIn}
							defaultOnline={signedIn}
							toast={toast}
						/>
					)}
				</SidebarMenuItem>
			</SidebarMenu>
		</SidebarGroup>
	);
}
